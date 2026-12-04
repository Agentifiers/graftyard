//! The `Audit` consumer on a site script, for `Names` and `Tokens` shards and `Authz` chains (`design/SHARED.md`,
//! "Multi-chain operations", Finisher). The pure half is `graftyard_identity::audit`.
//!
//! - **Leader alarm.** A leading member reads its log from the shard's committed `AuditCursor`, up to the first entry
//!   younger than `FINISH_AFTER`, and names what those entries owe. The batch runs in band in this isolate, one at a
//!   time per member, as `PrSync`'s first attempt does; the alarm comes back when the next entry is due. The batch's
//!   last command moves the cursor, so a batch lost with its isolate, a reset, or a new leader is run again from the
//!   cursor by whichever member leads. There is no queue re-send: a lost batch costs one alarm, which comes back
//!   after `RETRY_MS` [inference: identity groups have no consumer queue, and a batch is a few commands].
//! - **Batch.** Each owed item is planned from folds read through `fresh` (the `dep` read), its step committed through
//!   the lookup rule under a request id derived from the step, and planned again, until it owes nothing.
//! - **Repository steps.** A transfer's or an enterprise change's plan reads the repository chain (its settings owner
//!   and enterprise, from `{"q": {"tiers": ..}}`'s `settings`, and its committed config from `/status`) and has two
//!   steps there: the group's move, one `/move` step at a time on its leader until it answers `Done`, and the
//!   transfer's own `Settings` (repository format 32.10). A create's and a delete's (F59) read the chain's `created`
//!   and `deleted` rows too, and a chain with no group as `NoGroup`; their steps are the first settings, after
//!   creating the group under the owner's record, and the tombstone (`{"lifecycle": ..}`, 32.17).
//! - **The audit stream.** With an `AUDIT_STREAM` binding (a Basin Pipelines stream, DESIGN Stack), each batch
//!   first sends one row per event of its range (`audit::stream_rows`), then moves the cursor, so every event reaches
//!   the stream at least once, keyed by (chain, index, slot); a range that owes nothing but has rows gets a batch.
//! - **Off until enabled.** The cursor commands are formats 0x10.3, 0x11.3, and 0x12.4, which a member reads only once a site
//!   day put every member of the group on this release; until then `GRAFTYARD_AUDIT` is unset and nothing runs, as
//!   the edge sends no format before `FormatsEnable` (`design/SHARED.md`, the two-release rule). A fold whose cursor
//!   moved carries a trailing part the previous release's decoder refuses, so the edge, which decodes `Names` and
//!   `Tokens` folds, must run this release first too.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use graftyard_identity as id;
use graftyard_identity::audit::{self, AuditRead, Finisher, Want};
use graftyard_identity::finish::Step;
use graftyard_raft::{self as raft, Index, Role, codec};
use graftyard_types::{ChainId, RequestId, Timestamp, Ulid};
use serde_json::{Value, json};
use worker::wasm_bindgen_futures::{self, spawn_local};
use worker::*;

use crate::family::{Authz, Family, Names, Tokens};
use crate::host::Host;
use crate::now_ms;

/// Entries one alarm reads [guess].
const SCAN_MAX: u64 = 2_000;
/// A batch with no answer by then counts as lost [guess: a few commands, each up to the lookup's 20 s].
const BATCH_FOR: std::time::Duration = std::time::Duration::from_secs(120);
/// After a failed or lost batch, the alarm comes back this soon [guess].
const RETRY_MS: i64 = 30_000;
/// One `/move` step: a join measures two peers 20 times each, and a config change waits up to 20 s to commit.
const MOVE_STEP: std::time::Duration = std::time::Duration::from_secs(60);

thread_local! {
    /// Per member object of this isolate: the leadership whose batch is running.
    static RUNNING: RefCell<HashMap<String, (u64, u64)>> = RefCell::default();
}

/// The audit stream's binding: a Basin Pipelines stream (DESIGN, Stack). A site without it streams nothing, and the
/// consumer only finishes, as before.
const STREAM_BINDING: &str = "AUDIT_STREAM";
/// Rows one `send` carries at most [guess: well under the stream's 5 MB request limit at a few hundred bytes a row].
pub(crate) const STREAM_SEND_MAX: usize = 500;

pub(crate) fn stream_on(env: &Env) -> bool {
    js_sys::Reflect::get(env.as_ref(), &wasm_bindgen::JsValue::from_str(STREAM_BINDING))
        .is_ok_and(|b| !b.is_undefined())
}

/// `send(records)` on the stream binding, which resolves once the stream confirmed the rows.
pub(crate) async fn stream_send(env: &Env, rows: &[audit::StreamRow]) -> std::result::Result<(), String> {
    use wasm_bindgen::JsCast;
    let b = js_sys::Reflect::get(env.as_ref(), &wasm_bindgen::JsValue::from_str(STREAM_BINDING))
        .map_err(|_| "no audit stream binding")?;
    let send = js_sys::Reflect::get(&b, &wasm_bindgen::JsValue::from_str("send"))
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .ok_or("the audit stream binding has no send")?;
    let json = serde_json::to_string(rows).map_err(|e| e.to_string())?;
    let records = js_sys::JSON::parse(&json).map_err(|e| format!("{e:?}"))?;
    // The binding's `send` is an RPC stub: `send.call(..)` asks the stream for a method named "call" (site day 24), so
    // it is invoked through `Reflect.apply`, and it answers an `RpcPromise`, a thenable that is not a `Promise`
    // instance (site day 23), so its result is adopted through `Promise.resolve` [measured, probe graft-m4a-pprobe].
    let args = js_sys::Array::of1(&records);
    let p = js_sys::Reflect::apply(&send, &b, &args).map_err(|e| format!("audit stream send: {e:?}"))?;
    let p = js_sys::Promise::resolve(&p);
    wasm_bindgen_futures::JsFuture::from(p).await.map_err(|e| format!("audit stream send: {e:?}"))?;
    Ok(())
}

/// Whether this site runs the consumer: `GRAFTYARD_AUDIT` set to `1`, which a test install sets once a site day put
/// every member on a release that reads 0x10.3 and 0x11.3.
pub fn enabled(env: &Env) -> bool {
    env.var("GRAFTYARD_AUDIT").is_ok_and(|v| v.to_string() == "1")
}

/// A family the consumer reads: what its entries owe.
pub trait Audited: Family {
    fn owed(fold: &Self::Fold, e: &graftyard_raft::LogEntry<Self::Ev>) -> Vec<audit::Owed>;
    fn cursor(fold: &Self::Fold) -> Index;
}

impl Audited for Names {
    fn owed(_fold: &id::NamesFold, e: &graftyard_raft::LogEntry<id::NamesEvent>) -> Vec<audit::Owed> {
        audit::names_owed(e)
    }
    fn cursor(fold: &id::NamesFold) -> Index {
        fold.audit_cursor()
    }
}

impl Audited for Authz {
    fn owed(fold: &id::AuthzFold, e: &graftyard_raft::LogEntry<id::AuthzEvent>) -> Vec<audit::Owed> {
        fold.owner.map(|o| audit::authz_owed(o, e)).unwrap_or_default()
    }
    fn cursor(fold: &id::AuthzFold) -> Index {
        fold.audit_cursor()
    }
}

impl Audited for Tokens {
    fn owed(fold: &id::TokensFold, e: &graftyard_raft::LogEntry<id::TokensEvent>) -> Vec<audit::Owed> {
        audit::tokens_owed(fold, e)
    }
    fn cursor(fold: &id::TokensFold) -> Index {
        fold.audit_cursor()
    }
}

/// The leader's half, on the member's alarm.
pub async fn on_alarm<F: Audited>(h: &Rc<Host<F>>) {
    if !enabled(&h.env) {
        return;
    }
    let now = Timestamp(now_ms());
    let found = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else { return };
        let key = c.join.me.do_name.to_string();
        let leadership = (c.m.term().0, c.m.boot());
        if RUNNING.with(|r| r.borrow().get(&key) == Some(&leadership)) {
            return;
        }
        let fold = &c.m.group_fold().fold;
        let cursor = F::cursor(fold);
        let sql = h.state.storage().sql();
        let mut owed = Vec::new();
        let mut rows = Vec::new();
        let streaming = stream_on(&h.env);
        let chain = c.join.chain;
        let scanned = audit::scan(
            cursor,
            c.m.state().applied,
            now,
            SCAN_MAX,
            |i| c.m.entry_at(i).cloned().or_else(|| crate::host::stored_entry::<F>(&sql, i)),
            |_, e| {
                owed.extend(F::owed(fold, e));
                if streaming {
                    rows.extend(audit::stream_rows(chain, e));
                }
            },
        );
        (key, leadership, chain, cursor, scanned, owed, rows)
    };
    let (key, leadership, chain, cursor, scanned, owed, rows) = found;
    let scanned = match scanned {
        Ok(s) => s,
        Err(i) => return console_error!("audit {chain}: entry {} is in neither the member nor the stored log", i.0),
    };
    if h.fold_lost() {
        return;
    }
    if let Some(due) = scanned.next_due {
        h.arm_in((due.0.saturating_sub(now.0) as i64).max(1_000));
    }
    if !audit::needs_batch(cursor, scanned.through, &owed, rows.len()) {
        return;
    }
    RUNNING.with(|r| r.borrow_mut().insert(key.clone(), leadership));
    let w = Rc::downgrade(h);
    let env = h.env.clone();
    let through = scanned.through;
    spawn_local(async move {
        let t0 = now_ms();
        let r = crate::host::within(BATCH_FOR, batch(&env, chain, now, cursor, through, owed, rows))
            .await
            .unwrap_or_else(|| Err(format!("no answer in {} s", BATCH_FOR.as_secs())));
        match &r {
            Ok(v) => console_log!("audit {chain} {}..{} {}ms {v}", cursor.0, through.0, now_ms() - t0),
            Err(e) => console_error!("audit {chain} {}..{}: {e}", cursor.0, through.0),
        }
        RUNNING.with(|m| {
            let mut m = m.borrow_mut();
            if m.get(&key) == Some(&leadership) {
                m.remove(&key);
            }
        });
        let Some(h) = w.upgrade() else { return };
        h.arm_in(if r.is_ok() { 1_000 } else { RETRY_MS });
    });
}

/// The in-band first attempt for one item a commit point just left owed (a transfer's `Reserved` name), on the
/// leader of the chain it committed on: `{"owed": Owed}` runs a batch for that item alone now, with the cursor where it
/// is, under the same per-leadership guard as the alarm's batch, so the alarm does not run one beside it. The alarm
/// still scans the entry a minute later and finds nothing owed, or finishes what this attempt did not.
pub async fn finish_now<F: Audited>(h: &Rc<Host<F>>, body: Value) -> Result<Value> {
    let owed: audit::Owed = serde_json::from_value(body["owed"].clone())?;
    let (key, leadership, chain, cursor) = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else {
            return Ok(json!({ "error": "not the leader" }));
        };
        let key = c.join.me.do_name.to_string();
        (key, (c.m.term().0, c.m.boot()), c.join.chain, F::cursor(&c.m.group_fold().fold))
    };
    if RUNNING.with(|r| r.borrow().get(&key) == Some(&leadership)) {
        return Ok(json!({ "running": true }));
    }
    RUNNING.with(|r| r.borrow_mut().insert(key.clone(), leadership));
    let env = h.env.clone();
    let w = Rc::downgrade(h);
    spawn_local(async move {
        let t0 = now_ms();
        let now = Timestamp(now_ms());
        let r = crate::host::within(BATCH_FOR, batch(&env, chain, now, cursor, cursor, vec![owed], Vec::new()))
            .await
            .unwrap_or_else(|| Err(format!("no answer in {} s", BATCH_FOR.as_secs())));
        match &r {
            Ok(v) => console_log!("audit {chain} in band {}ms {v}", now_ms() - t0),
            Err(e) => console_error!("audit {chain} in band: {e}"),
        }
        RUNNING.with(|m| {
            let mut m = m.borrow_mut();
            if m.get(&key) == Some(&leadership) {
                m.remove(&key);
            }
        });
        if let Some(h) = w.upgrade() {
            h.arm_in(RETRY_MS);
        }
    });
    Ok(json!({ "started": true }))
}

/// One batch: plan, read, and commit until it is done.
async fn batch(
    env: &Env,
    chain: ChainId,
    now: Timestamp,
    from: Index,
    through: Index,
    owed: Vec<audit::Owed>,
    rows: Vec<audit::StreamRow>,
) -> std::result::Result<Value, String> {
    // The range's stream rows go first: the cursor commits only after the stream confirmed them, so a lost batch sends
    // them again (at least once; a reader deduplicates on `id`).
    let streamed = rows.len();
    for part in rows.chunks(STREAM_SEND_MAX) {
        stream_send(env, part).await?;
    }
    let mut f = Finisher::new(chain, now, from, through, owed).streamed(streamed);
    for _ in 0..1_000 {
        match f.want() {
            Want::Read(chains) => {
                for c in chains {
                    let fold = match c {
                        ChainId::Repo(r) => read_repo(env, r).await?,
                        ChainId::Network(n) => read_network(env, n).await?,
                        c => read(env, c).await?,
                    };
                    f.read(c, fold);
                }
            }
            Want::Submit(step) => {
                let refused = submit(env, step).await?;
                f.submitted(refused);
            }
            Want::Done(r) => return Ok(json!(r)),
            Want::Stuck(o) => return Err(format!("stuck on {o:?}")),
        }
    }
    Err("the batch did not converge".into())
}

/// A chain's fold through its leader's `fresh` (`{"q": {"dep": true}}`), or its empty fold when no group exists.
async fn read(env: &Env, chain: ChainId) -> std::result::Result<AuditRead, String> {
    let record = crate::release::record_for(env, chain).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    let q = json!({ "q": { "dep": true } }).to_string();
    let bytes = match graftyard_lookup::call_opt(&b, chain, &record, "/read", q.as_bytes()).await? {
        Some((v, _, _)) => Some(
            v.get("value")
                .and_then(Value::as_str)
                .and_then(crate::host::unhex)
                .ok_or_else(|| format!("{chain}: no fold in {v}"))?,
        ),
        None => None,
    };
    let e = |x: codec::CodecError| format!("{chain}: {x}");
    Ok(match (chain, bytes) {
        (ChainId::Names(s), None) => AuditRead::Names(id::NamesFold::new(s)),
        (ChainId::Names(_), Some(b)) => AuditRead::Names(codec::from_bytes(&b).map_err(e)?),
        (ChainId::Tokens(s), None) => AuditRead::Tokens(id::TokensFold::new(s)),
        (ChainId::Tokens(_), Some(b)) => AuditRead::Tokens(codec::from_bytes(&b).map_err(e)?),
        (ChainId::Authz(o), None) => AuditRead::Authz(id::AuthzFold::new(o)),
        (ChainId::Authz(_), Some(b)) => AuditRead::Authz(codec::from_bytes(&b).map_err(e)?),
        (ChainId::Identity(a), None) => AuditRead::Identity(id::IdentityFold::new(a)),
        (ChainId::Identity(_), Some(b)) => AuditRead::Identity(codec::from_bytes(&b).map_err(e)?),
        (other, _) => return Err(format!("audit reads no {other}")),
    })
}

/// A repository chain's owner, enterprise, group, and life, by its id: the `RepoOwner` row names the owner whose
/// record places it, and its leader answers the `settings` row, the `created` and `deleted` rows, and its committed
/// config. A chain with no group reads as `NoGroup` under its `RepoOwner` owner: a create cut short before `InitRepo`.
async fn read_repo(env: &Env, repo: graftyard_types::RepoId) -> std::result::Result<AuditRead, String> {
    use graftyard_identity::finish::RepoLife;
    let (chain, record, owner) = repo_target(env, repo).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    let q = json!({ "q": { "settings": true } }).to_string();
    let Some((v, _, t)) = graftyard_lookup::call_opt(&b, chain, &record, "/read", q.as_bytes()).await? else {
        let r = audit::RepoRead {
            owner,
            enterprise: None,
            voters: Vec::new(),
            home: record.home,
            life: RepoLife::NoGroup,
            actions_held: false,
        };
        return Ok(AuditRead::Repo(r));
    };
    let stub = b.member(t.site, &t.do_name).map_err(|e| e.to_string())?;
    let mut res = stub.fetch_with_str("https://member/status").await.map_err(|e| e.to_string())?;
    let st: Value = res.json().await.map_err(|e| e.to_string())?;
    let cfg: raft::GroupConfig = serde_json::from_value(st.pointer("/config/config").cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("{chain}: status: {e}"))?;
    let voters: Vec<graftyard_types::SiteId> = raft::quorums::voters(&cfg).into_iter().collect();
    let home = match &cfg {
        raft::GroupConfig::Normal(p) | raft::GroupConfig::Degraded { placement: p, .. } => p.home(),
        raft::GroupConfig::Joint { new, .. } => new.home(),
    };
    let account = |k: &str| serde_json::from_value::<Option<graftyard_types::AccountId>>(v["value"][k].clone());
    let o = account("owner").map_err(|e| e.to_string())?.unwrap_or(owner);
    let e = account("enterprise").map_err(|e| e.to_string())?;
    let life = match (v["value"]["deleted"].as_bool(), v["value"]["created"].as_bool()) {
        (Some(true), _) => RepoLife::Deleted,
        (_, Some(true)) => RepoLife::Created,
        _ => RepoLife::Open,
    };
    // F125: a deleted repository's Actions data is read only once its tombstone is in, and only on the owner's shard
    // and home bucket that hold it.
    let actions_held = match life {
        RepoLife::Deleted => crate::actions_cache::repo_held(env, owner, &record, repo).await?,
        _ => false,
    };
    Ok(AuditRead::Repo(audit::RepoRead { owner: o, enterprise: e, voters, home, life, actions_held }))
}

/// A network chain's forks through its leader's `fresh`, under the root repository owner's record; no group yet reads
/// as no forks (AM3-WP2a: the first fork's `ForkAdded` creates it).
async fn read_network(env: &Env, n: graftyard_types::NetworkId) -> std::result::Result<AuditRead, String> {
    let (chain, record, _) = network_target(env, n).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    let q = json!({ "q": { "dep": true } }).to_string();
    let Some((v, _, _)) = graftyard_lookup::call_opt(&b, chain, &record, "/read", q.as_bytes()).await? else {
        return Ok(AuditRead::Network(audit::NetworkRead::default()));
    };
    let bytes = v
        .get("value")
        .and_then(Value::as_str)
        .and_then(crate::host::unhex)
        .ok_or_else(|| format!("{chain}: no fold"))?;
    let fold: graftyard_git::network::NetworkFold = codec::from_bytes(&bytes).map_err(|e| format!("{chain}: {e}"))?;
    Ok(AuditRead::Network(fold.read()))
}

/// The network chain's id, record, and owner: the root repository's `RepoOwner` row names the owner whose record
/// places it (`design/DESIGN.md`, Shape, `Placement`).
async fn network_target(
    env: &Env,
    n: graftyard_types::NetworkId,
) -> std::result::Result<(ChainId, graftyard_types::PlacementRecord, graftyard_types::AccountId), String> {
    let owner = crate::member::repo_owner(env, n.root()).await?;
    let record = crate::member::owner_record(env, owner).await?;
    Ok((ChainId::Network(n), record, owner))
}

/// A network step: `ForkAdded`, after creating the chain's group under the root owner's record on first use.
async fn network_step(
    env: &Env,
    n: graftyard_types::NetworkId,
    step: &graftyard_identity::finish::NetworkStep,
) -> std::result::Result<bool, String> {
    use graftyard_git::network::{NetworkCmd, NetworkOp};
    use graftyard_identity::finish::NetworkStep;
    let (chain, record, owner) = network_target(env, n).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    graftyard_lookup::create(&b, chain, &record, &json!({ "owner": owner })).await?;
    let NetworkStep::ForkAdded { repo, parent } = *step;
    let cmd = NetworkCmd { cred: graftyard_types::CredentialShard::NONE, op: NetworkOp::ForkAdded { repo, parent } };
    let cmd = serde_json::to_value(&cmd).map_err(|e| e.to_string())?;
    let done = graftyard_lookup::commit_as(&b, chain, &record, request_id(chain, &cmd), cmd).await?;
    if done.get("ok").is_some() {
        Ok(false)
    } else if done.get("refused").is_some() {
        Ok(true)
    } else {
        Err(format!("{chain}: {done}"))
    }
}

/// The parent's branches and tags for a fork's first touch, read a page at a time from the parent's leader, with the
/// index they were read at: the fork's `cut`. More than `FORK_REFS_MAX` is refused by the command.
async fn parent_refs(
    b: &graftyard_lookup::Bindings<'_>,
    env: &Env,
    parent: graftyard_types::RepoId,
) -> std::result::Result<(Index, Vec<(graftyard_git::refs::RefName, graftyard_git::refs::ObjectId)>), String> {
    use graftyard_git::group::{RefsReply, refs_query};
    use graftyard_git::refs::{ObjectId, RefName};
    let (chain, record, _) = repo_target(env, parent).await?;
    let (mut out, mut cut) = (Vec::new(), Index(0));
    for prefix in [&b"refs/heads/"[..], &b"refs/tags/"[..]] {
        let mut after: Option<String> = None;
        loop {
            let q = refs_query(prefix, after.as_deref(), graftyard_git::lifecycle::FORK_REFS_MAX + 1);
            let (v, _) = graftyard_lookup::call(b, chain, &record, "/read", &q).await?;
            let page = match serde_json::from_value::<RefsReply>(v).map_err(|e| e.to_string())? {
                RefsReply::Page { value, index } => {
                    cut = cut.max(Index(index));
                    value
                }
                RefsReply::Error { error } => return Err(format!("{chain} refs: {error:?}")),
            };
            for (n, o) in page.refs {
                let name = RefName::parse(n.as_bytes()).map_err(|e| format!("{n}: {e:?}"))?;
                let oid = ObjectId::parse_hex(o.as_bytes()).ok_or_else(|| format!("{n}: bad oid {o}"))?;
                out.push((name, oid));
            }
            if out.len() > graftyard_git::lifecycle::FORK_REFS_MAX {
                return Ok((cut, out));
            }
            match page.next {
                Some(n) => after = Some(n),
                None => break,
            }
        }
    }
    Ok((cut, out))
}

/// The chain, record, and owner of a repository: its owner's record from the `RepoOwner` row. During a transfer the
/// row still names the source until the last step, and the group answers through either record's members.
async fn repo_target(
    env: &Env,
    repo: graftyard_types::RepoId,
) -> std::result::Result<(ChainId, graftyard_types::PlacementRecord, graftyard_types::AccountId), String> {
    let owner = crate::member::repo_owner(env, repo).await?;
    let record = crate::member::owner_record(env, owner).await?;
    Ok((ChainId::Repo(repo), record, owner))
}

/// A repository's network from its `RepoOwner` row (`repoNetwork`, Names 0x10.4): a fork's, else its own id.
async fn repo_network(
    env: &Env,
    repo: graftyard_types::RepoId,
) -> std::result::Result<graftyard_types::NetworkId, String> {
    let chain = ChainId::Names(id::name_shard(&id::NameKey::Repo(repo)));
    let record = crate::release::system_record(env, chain).await?;
    let q = json!({ "q": { "repoNetwork": repo.0.0 } });
    let (v, _) = crate::lookup::call(env, chain, &record, "/read", &q).await?;
    let n = v.pointer("/value/repoNetwork").cloned().unwrap_or(Value::Null);
    let n: Option<graftyard_types::NetworkId> = serde_json::from_value(n).map_err(|e| e.to_string())?;
    Ok(n.unwrap_or(graftyard_types::NetworkId::of_root(repo)))
}

/// A repository step: the group's move, one `/move` step on its leader until `Done`, or the transfer's `Settings`.
async fn repo_step(
    env: &Env,
    repo: graftyard_types::RepoId,
    step: &graftyard_identity::finish::RepoStep,
) -> std::result::Result<bool, String> {
    use graftyard_identity::finish::RepoStep;
    let (chain, record, owner) = repo_target(env, repo).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    match step {
        RepoStep::Move { to } => {
            // Each step joins a member or waits for a config to commit, well past the lookup's 3.5 s call: the
            // leader is found once, then called with a step's own deadline.
            let body = json!({ "to": to }).to_string();
            let probe = json!({ "q": { "probe": true } }).to_string();
            // 40 steps, not counting the asks a step holds while the next leader's shard warms: those end within
            // WARM_BEFORE_TRANSFER on their own.
            let mut steps = 0;
            while steps < 40 {
                steps += 1;
                let (_, _, t) = graftyard_lookup::call_opt(&b, chain, &record, "/read", probe.as_bytes())
                    .await?
                    .ok_or_else(|| format!("{chain}: no group"))?;
                let Some((_, v)) =
                    graftyard_lookup::post_within(&b, t.site, &t.do_name, "/move", body.as_bytes(), MOVE_STEP).await
                else {
                    graftyard_lookup::forget_leader(chain);
                    continue;
                };
                console_log!("audit move {chain}: {v}");
                if v["step"] == "Done" {
                    return Ok(false);
                }
                // Refused before the step, or by `reconfigure` because leadership moved under it (`"NotLeader(..)"`,
                // hosted BF-30 transfer #20): the next step goes to the new leader.
                if v.pointer("/error/notLeader").is_some()
                    || v["error"].as_str().is_some_and(|e| e.starts_with("NotLeader"))
                {
                    graftyard_lookup::forget_leader(chain);
                    continue;
                }
                if let Some(e) = v.get("error") {
                    return Err(format!("{chain} move: {e}"));
                }
                // The step waits for the next leader site's git cache shard (G11): ask again shortly.
                if v.pointer("/ok/warming").is_some() {
                    steps -= 1;
                    worker::Delay::from(std::time::Duration::from_secs(5)).await;
                    continue;
                }
                // A transfer completes within the LEASE; the next step goes to the new leader.
                if v["ok"].get("transfer").is_some() {
                    worker::Delay::from(std::time::Duration::from_millis(1_500)).await;
                    graftyard_lookup::forget_leader(chain);
                }
            }
            Err(format!("{chain}: the move did not finish in 40 steps"))
        }
        RepoStep::Settings { owner, enterprise } => {
            let cmd = graftyard_git::repo::RepoCmd::Transfer(graftyard_git::transfer::TransferSettings {
                owner: *owner,
                enterprise: *enterprise,
                request: request_id(chain, &json!({ "owner": owner, "enterprise": enterprise })),
            });
            repo_commit(&b, chain, &record, cmd).await
        }
        RepoStep::Init { owner, .. } => {
            // The edge died before its README push or `InitRepo`, perhaps before any member joined.
            graftyard_lookup::create(&b, chain, &record, &json!({ "owner": owner })).await?;
            let mut cmd = graftyard_git::lifecycle::of_step(step, RequestId(Ulid(0)))
                .expect("an init step maps to a lifecycle command")?;
            let request = request_id(chain, &serde_json::to_value(&cmd.op).map_err(|e| e.to_string())?);
            cmd.request = request;
            repo_commit(&b, chain, &record, graftyard_git::repo::RepoCmd::Lifecycle(cmd)).await
        }
        RepoStep::DropActions => crate::actions_cache::drop_repo(env, &b, owner, &record, repo).await.map(|()| false),
        // A fork's first touch: its group under the owner's record, then `Genesis`, the first settings, and the
        // parent's branches and tags read now from the parent's leader (`graftyard_git::lifecycle`, `Fork`).
        RepoStep::Fork { owner, parent, .. } => {
            graftyard_lookup::create(&b, chain, &record, &json!({ "owner": owner })).await?;
            let (cut, refs) = parent_refs(&b, env, *parent).await?;
            let mut cmd = graftyard_git::lifecycle::fork_of_step(step, cut, refs, RequestId(Ulid(0)))
                .expect("a fork step maps to a lifecycle command")?;
            // The request id names the fork and its parent, not the refs read, so a re-sent first touch after a
            // parent push is answered from the first one's `request` row.
            cmd.request = request_id(chain, &json!({ "fork": parent }));
            repo_commit(&b, chain, &record, graftyard_git::repo::RepoCmd::Lifecycle(cmd)).await
        }
        // A detached fork's first touch (M7-WP14 residency): its group under the owner's record, the parent's branches
        // and tags read now, their objects copied out of the parent's network into one pack in the fork's own
        // buckets (`crate::archive::detach_copy`), then `Detach` with that pack (`graftyard_git::lifecycle`, Detach).
        RepoStep::Detach { owner, parent, .. } => {
            graftyard_lookup::create(&b, chain, &record, &json!({ "owner": owner })).await?;
            let (cut, refs) = parent_refs(&b, env, *parent).await?;
            let request = request_id(chain, &json!({ "detach": parent }));
            let pack = if refs.is_empty() || refs.len() > graftyard_git::lifecycle::FORK_REFS_MAX {
                None
            } else {
                let (parent_chain, parent_record, _) = repo_target(env, *parent).await?;
                let network = repo_network(env, *parent).await?;
                let mut roots: Vec<_> = refs.iter().map(|(_, o)| *o).collect();
                roots.sort();
                roots.dedup();
                let pack = crate::archive::detach_copy(
                    env,
                    parent_chain,
                    parent_record,
                    network,
                    &roots,
                    chain,
                    record.clone(),
                    request,
                )
                .await?;
                Some(pack)
            };
            let cmd = graftyard_git::lifecycle::detach_of_step(step, cut, refs, pack, request)
                .expect("a detach step maps to a lifecycle command")?;
            // Under the request id the copied pack's metadata names, so the sweeper finds the `request` row that
            // names the pack and marks it; a copy whose `Detach` never commits is an orphan it deletes.
            repo_commit_as(&b, chain, &record, request, graftyard_git::repo::RepoCmd::Lifecycle(cmd)).await
        }
        RepoStep::Delete { .. } | RepoStep::Undelete { .. } => {
            let mut cmd = graftyard_git::lifecycle::of_step(step, RequestId(Ulid(0)))
                .expect("a delete or undelete step maps to a lifecycle command")?;
            let request = request_id(chain, &serde_json::to_value(&cmd.op).map_err(|e| e.to_string())?);
            cmd.request = request;
            repo_commit(&b, chain, &record, graftyard_git::repo::RepoCmd::Lifecycle(cmd)).await
        }
    }
}

/// Commits a finisher's repository command under a request id derived from it. `Ok(true)` when the leader refused it.
async fn repo_commit(
    b: &graftyard_lookup::Bindings<'_>,
    chain: ChainId,
    record: &graftyard_types::PlacementRecord,
    cmd: graftyard_git::repo::RepoCmd,
) -> std::result::Result<bool, String> {
    let rid = request_id(chain, &serde_json::to_value(&cmd).map_err(|e| e.to_string())?);
    repo_commit_as(b, chain, record, rid, cmd).await
}

/// `repo_commit` under the request id `rid`.
async fn repo_commit_as(
    b: &graftyard_lookup::Bindings<'_>,
    chain: ChainId,
    record: &graftyard_types::PlacementRecord,
    rid: RequestId,
    cmd: graftyard_git::repo::RepoCmd,
) -> std::result::Result<bool, String> {
    let cmd = serde_json::to_value(&cmd).map_err(|e| e.to_string())?;
    let done = graftyard_lookup::commit_as(b, chain, record, rid, cmd).await?;
    if done.get("ok").is_some() {
        Ok(false)
    } else if done.get("refused").is_some() {
        Ok(true)
    } else {
        Err(format!("{chain}: {done}"))
    }
}

/// Commits a step under a request id derived from it, so a batch run twice answers the second from the first's
/// `request` row. `Ok(true)` when the leader refused it.
async fn submit(env: &Env, step: Step) -> std::result::Result<bool, String> {
    let (chain, cmd) = match &step {
        Step::Repo(r, s) => return repo_step(env, *r, s).await,
        Step::Network(n, s) => return network_step(env, *n, s).await,
        Step::Names(c, cmd) => (*c, serde_json::to_value(cmd)),
        Step::Tokens(c, cmd) => (*c, serde_json::to_value(cmd)),
        Step::Authz(c, cmd) => (*c, serde_json::to_value(cmd)),
        Step::Identity(c, cmd) => (*c, serde_json::to_value(cmd)),
    };
    let cmd = cmd.map_err(|e| e.to_string())?;
    let record = crate::release::record_for(env, chain).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    graftyard_lookup::create(&b, chain, &record, &json!({})).await?;
    let done = graftyard_lookup::commit_as(&b, chain, &record, request_id(chain, &cmd), cmd).await?;
    if done.get("ok").is_some() {
        Ok(false)
    } else if done.get("refused").is_some() {
        Ok(true)
    } else {
        Err(format!("{chain}: {done}"))
    }
}

/// A step's request id: the tag `0x4155` ("AU") in the top 16 bits, which no edge-minted id has before the year
/// 10889, then 112 bits of SHA-256 over the chain and the command.
fn request_id(chain: ChainId, cmd: &Value) -> RequestId {
    use sha2::Digest as _;
    let h = sha2::Sha256::new().chain_update(chain.to_string()).chain_update(cmd.to_string()).finalize();
    let low = u128::from_be_bytes(h[..16].try_into().expect("16 bytes")) & ((1u128 << 112) - 1);
    RequestId(Ulid((0x4155u128 << 112) | low))
}
