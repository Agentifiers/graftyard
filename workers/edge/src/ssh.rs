//! Native git over SSH at the edge (`design/DESIGN.md`, Shape, "SSH front"; journey 4, step 3; `build/BUILD-PLAN.md`,
//! M6-WP2).
//!
//! - `connect`, the script's `connect()` handler, is the origin of the install's Spectrum TCP app on port 22
//!   (`traffic_type: "worker"`). It opens each site's `SshFront` object (`ssh#<site>`, binding `SSHFRONT_<n>`) in turn
//!   until one answers with `graft-sshd`'s banner, and only then pipes the client's bytes, so a front that is down is
//!   passed over before the client has sent it anything. It waits at most `FRONT_WAIT` on one front and `FRONTS_WAIT`
//!   on the search, inside a client's 30 s `ConnectTimeout` (F170).
//! - Calls from a site's `SshOutbound` arrive over that site's `EDGE` binding with `props` `{"ssh": true}`
//!   (`from_front`). Their caller is the key in `x-graftyard-ssh-key`, which `graft-sshd` verified; they reach only
//!   `GET /_graftyard/ssh/key` and git's smart-HTTP routes. A public request has no props, so the header means nothing
//!   on it. A push then takes the HTTPS path whole, with `Credential::Ssh` (format 32.26), and its leader re-reads the
//!   key's `Tokens` row once per entry, so a removed key refuses every command decided after the removal (BF-52).
//! - `GET /api/graftyard/v1/meta/ssh` lists both host-key slots as the sites' registries read them from Secrets Store,
//!   and the active one from the `Release` view, so a rotation needs no new edge version (BF-46, BF-51).
//! - `DELETE /user/keys/{id}` (GHES's "Delete a public SSH key") removes the key's `Tokens` row, then its listing.

use graftyard_identity::{Actor, Credential, Fingerprint, Principal, ScopeSet, UserId, fingerprint_shard};
use graftyard_types::{AccountId, ChainId, Digest};
use graftyard_wire::Reply;
use js_sys::{Function, Object, Reflect, Uint8Array};
use serde_json::{Value, json};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use worker::*;

use crate::Ctx;

/// The key lookup `graft-sshd` makes before it accepts a client key.
pub const KEY_PATH: &str = "/_graftyard/ssh/key";
/// The header that carries the verified key's SHA-256 fingerprint, hex.
pub const KEY_HEADER: &str = "x-graftyard-ssh-key";
pub const META_PATH: &str = "/api/graftyard/v1/meta/ssh";

/// Whether this invocation came over an `EDGE` binding whose `props` mark it as a site's SSH front.
pub fn from_front(ctx: &Context) -> bool {
    ctx.props::<Value>().ok().is_some_and(|p| p["ssh"] == json!(true))
}

/// The only paths a front's call may reach: the key lookup and git's smart-HTTP routes.
pub fn front_path(path: &str) -> bool {
    path == KEY_PATH || ["/info/refs", "/git-upload-pack", "/git-receive-pack"].iter().any(|s| path.ends_with(s))
}

#[derive(serde::Deserialize)]
struct KeyRow {
    account: AccountId,
    repo: Option<Value>,
}

/// The key's `Tokens` row on its `fingerprint_shard`, read through `fresh`: `Some(account)` for a user's key, `None`
/// for an unknown or removed one and for a deploy key, which never acts as a user.
async fn key_owner(c: &Ctx<'_>, fp: &Fingerprint) -> std::result::Result<Option<AccountId>, String> {
    let v =
        crate::system_read(c, ChainId::Tokens(fingerprint_shard(fp)), json!({ "sshKey": Digest(fp.0).hex() })).await?;
    let row: Option<KeyRow> = serde_json::from_value(v["sshKey"].clone()).map_err(|e| e.to_string())?;
    Ok(row.filter(|r| r.repo.is_none()).map(|r| r.account))
}

fn fingerprint(s: &str) -> Option<Fingerprint> {
    Digest::parse_hex(s).map(|d| Fingerprint(d.0))
}

/// The caller of a front's request: the user whose key it is, or `None`.
pub async fn principal(c: &Ctx<'_>, req: &Request) -> Result<Option<Principal>> {
    let Some(fp) = req.headers().get(KEY_HEADER)?.as_deref().and_then(fingerprint) else { return Ok(None) };
    let owner = key_owner(c, &fp).await.map_err(Error::RustError)?;
    Ok(owner.map(|a| Principal {
        actor: Actor::User(UserId(a)),
        scopes: ScopeSet(1),
        credential: Credential::Ssh(fp),
        sso_orgs: smallvec::SmallVec::new(),
    }))
}

/// `GET /_graftyard/ssh/key?fp=<hex>`, a front's only: 200 for a user's key, 404 for none, 503 when the read failed,
/// which `graft-sshd` retries.
pub async fn key(c: &Ctx<'_>, req: &Request) -> Result<Response> {
    if !c.ssh_front {
        return crate::text(c.rid, 404, "Not Found\n");
    }
    let url = req.url()?;
    let fp = url.query_pairs().find(|(k, _)| k == "fp").and_then(|(_, v)| fingerprint(&v));
    let Some(fp) = fp else { return crate::text(c.rid, 400, "fp is 64 hex characters\n") };
    match key_owner(c, &fp).await {
        Ok(Some(a)) => crate::text(c.rid, 200, &json!({ "account": a.0.0 }).to_string()),
        Ok(None) => crate::text(c.rid, 404, "no such key\n"),
        Err(e) => crate::text(c.rid, 503, &format!("the key's row did not answer; retry ({e})\n")),
    }
}

/// How long an isolate keeps the host-key slots a site's registry answered [guess]: a slot written to Secrets Store is
/// listed within a minute, as `graft-sshd` announces it.
const SLOTS_FOR_MS: u64 = 60_000;

thread_local! {
    /// This isolate's host-key slots from a site's registry, and when they were read (`site_slots`).
    static SLOTS: std::cell::RefCell<Option<(u64, Value)>> = const { std::cell::RefCell::new(None) };
}

/// Both slots' public keys, `{"A": [...], "B": [...]}`, from the `ssh` registry object of the first active site that
/// answers with any key (`/ssh_slots`, which reads that site's Secrets Store bindings), kept `SLOTS_FOR_MS`.
async fn site_slots(c: &Ctx<'_>) -> Option<Value> {
    let now = graftyard_lookup::now_ms();
    let kept = SLOTS.with(|s| s.borrow().as_ref().filter(|(at, _)| now < at + SLOTS_FOR_MS).map(|(_, v)| v.clone()));
    if kept.is_some() {
        return kept;
    }
    let b = c.bindings();
    for site in c.sites.0.iter().filter(|s| !s.spare) {
        let Ok(stub) = b.registry(site.id, "ssh") else { continue };
        let call = async {
            let mut r = stub.fetch_with_str("https://registry/ssh_slots").await.ok()?;
            if r.status_code() != 200 {
                return None;
            }
            r.json::<Value>().await.ok()
        };
        let Some(Some(v)) = graftyard_lookup::within(graftyard_lookup::CALL, call).await else { continue };
        let listed = |slot: &str| v[slot].as_array().map(Vec::len);
        // A site whose bindings hold no key (an unbound store) is passed over.
        if let (Some(a), Some(b)) = (listed("A"), listed("B"))
            && a + b > 0
        {
            SLOTS.with(|s| *s.borrow_mut() = Some((now, v.clone())));
            return Some(v);
        }
    }
    None
}

/// `GET /api/graftyard/v1/meta/ssh`: both host-key slots, `{"active", "slots": {"A": [...], "B": [...]}}`, each key's
/// type, public key, and SHA-256 fingerprint. The slots are a site's (`site_slots`), or `SSH_HOST_KEYS`, which the
/// deploy writes, when no site answers; `active` is the `Release` view's `SshHostKeys` slot, or `SSH_HOST_KEYS`' own
/// while the view holds no entry. 404 where the install has SSH off.
pub async fn meta(c: &Ctx<'_>) -> Result<Response> {
    if !c.cfg.ssh_option {
        return crate::text(c.rid, 404, "SSH is off on this install\n");
    }
    let var: Option<Value> = c.env.var("SSH_HOST_KEYS").ok().and_then(|v| serde_json::from_str(&v.to_string()).ok());
    let Some(slots) = site_slots(c).await.or_else(|| var.as_ref().map(|v| v["slots"].clone())) else {
        return crate::text(c.rid, 503, "no site listed the SSH host keys; retry\n");
    };
    if let Some(a) = &c.anchor {
        graftyard_lookup::view::ensure(&c.bindings(), a, Some(c.ctx)).await;
    }
    let viewed = graftyard_lookup::view::with(|r| {
        (r.count() > 0).then(|| r.fold.slot(graftyard_release::SecretName::SshHostKeys))
    });
    let active = match viewed {
        Some(0) => json!("A"),
        Some(_) => json!("B"),
        None => var.as_ref().and_then(|v| v.get("active").cloned()).unwrap_or(json!("A")),
    };
    let h = crate::headers(c.rid)?;
    h.set("content-type", "application/json; charset=utf-8")?;
    Ok(Response::ok(json!({ "active": active, "slots": slots }).to_string())?.with_headers(h))
}

/// `DELETE /user/keys/{id}`: the caller's key with that id (`keys::key_id`) is removed on its `fingerprint_shard`, the
/// commit point a push's leader re-reads, then from the caller's list. 204 after both, 404 for a key the caller
/// does not list.
pub async fn delete_key(c: &Ctx<'_>, req: &Request, id: &str) -> Result<Reply> {
    const DOC: &str = "rest/users/keys#delete-a-public-ssh-key-for-the-authenticated-user";
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", DOC));
    };
    let Actor::User(u) = who.actor else { return Ok(Reply::error(403, "Resource not accessible by integration", DOC)) };
    let Some(fp) = crate::keys::listed(c, u.0).await?.into_iter().find(|f| id.parse() == Ok(crate::keys::key_id(f)))
    else {
        return Ok(Reply::error(404, "Not Found", DOC));
    };
    let cred = who.credential_shard();
    let remove = json!({ "cred": cred, "op": { "RemoveSshKey": { "fingerprint": fp } } });
    match crate::ident::commit_system(c, ChainId::Tokens(fingerprint_shard(&fp)), remove).await {
        Ok(d) if d.get("ok").is_some() || d.pointer("/refused/err").and_then(Value::as_str) == Some("NoKey") => {}
        Ok(d) => return Ok(crate::api::unavailable(&format!("the key's removal was refused: {}", d["refused"]))),
        Err(x) => return Ok(x),
    }
    let unlist = json!({ "cred": cred, "op": { "RemoveCredential": { "credential": { "SshKey": fp } } } });
    match crate::ident::commit_owner(c, ChainId::Identity(u.0), u.0, unlist).await {
        Ok(d) if d.get("ok").is_some() => Ok(Reply::empty(204)),
        // The key is gone from `Tokens`, so it authenticates nothing; only its listing is left.
        Ok(d) => Ok(crate::api::unavailable(&format!("the key's listing was not removed: {}", d["refused"]))),
        Err(x) => Ok(x),
    }
}

// ---- the `connect()` handler ----

fn call(o: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue> {
    let f: Function = Reflect::get(o, &name.into())?.dyn_into()?;
    Ok(f.apply(o, &args.iter().collect())?)
}

async fn wait(p: JsValue) -> Result<JsValue> {
    Ok(JsFuture::from(js_sys::Promise::from(p)).await?)
}

/// Site `site`'s front, dialed: the socket its banner comes on.
fn dial(env: &Env, site: &graftyard_types::Site) -> Result<JsValue> {
    let ns = env.durable_object(&format!("SSHFRONT_{}", site.id.0))?;
    let stub: JsValue =
        ns.get_by_name_with_location_hint(&format!("ssh#{}", site.id.0), site.region.hint())?.into_rpc();
    let opts = Object::new();
    Reflect::set(&opts, &"allowHalfOpen".into(), &true.into())?;
    call(&stub, "connect", &["ssh:22".into(), opts.into()])
}

/// The first bytes `sock` sent (`graft-sshd`'s banner), or `None` when it closed first.
async fn banner(sock: JsValue) -> Result<Option<Uint8Array>> {
    wait(Reflect::get(&sock, &"opened".into())?).await?;
    let reader = call(&Reflect::get(&sock, &"readable".into())?, "getReader", &[])?;
    let first = wait(call(&reader, "read", &[])?).await?;
    call(&reader, "releaseLock", &[])?;
    let value = Reflect::get(&first, &"value".into())?;
    if Reflect::get(&first, &"done".into())?.is_truthy() || value.is_undefined() {
        return Ok(None);
    }
    Ok(Some(value.unchecked_into()))
}

/// How long `connect()` waits on one front for its banner before it takes the next in `order` (F170). B0-24a's push
/// #4736 waited on site c's warm front until OpenSSH's 30 s `ConnectTimeout` while sites a and b were serving; the
/// row's 5,123 sessions that worked took at most 8.0 s end to end, p99 5.3 s, and a cold start is 2 to 6 s [measured,
/// `tests/m6/results/m6-wp2.md`], so 10 s cuts no front that would have served.
pub const FRONT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// The whole search's bound, under the 30 s `ConnectTimeout` B0-24a's clients ran with: two fronts get their full
/// `FRONT_WAIT`, a third what is left, and the client is closed before it times out on its own.
pub const FRONTS_WAIT: std::time::Duration = std::time::Duration::from_secs(27);

/// How one front's try ended without a banner.
#[derive(Debug, PartialEq)]
pub enum FrontMiss<E> {
    /// It closed before any byte: a cold or draining front (`workers/site/ssh.mjs`, `open`).
    Closed,
    Failed(E),
    /// No banner in `FRONT_WAIT`.
    Late,
    /// No banner when `FRONTS_WAIT` ran out, which ends the search.
    OutOfTime,
}

/// Tries fronts `0..n` in turn: `open(i)` dials front `i` and returns its handle and its banner read, which races
/// `FRONT_WAIT` and the search's `FRONTS_WAIT` on `sleep`'s clock. The first banner wins, with its front's handle;
/// every front that missed is told to `missed` and closed with `close`, so a late front's socket is not left open. A
/// late front's own start is not stopped: the object keeps a cold start it began (`workers/site/ssh.mjs`, `up`).
async fn first_front<H, T, E, Fut, D>(
    n: usize,
    mut open: impl FnMut(usize) -> std::result::Result<(H, Fut), E>,
    mut close: impl FnMut(H),
    mut missed: impl FnMut(usize, FrontMiss<E>),
    sleep: impl Fn(std::time::Duration) -> D,
) -> Option<(usize, H, T)>
where
    Fut: std::future::Future<Output = std::result::Result<Option<T>, E>>,
    D: std::future::Future<Output = ()>,
{
    use futures_util::future::{Either, select};
    let mut all = std::pin::pin!(sleep(FRONTS_WAIT));
    for i in 0..n {
        let (h, read) = match open(i) {
            Ok(x) => x,
            Err(e) => {
                missed(i, FrontMiss::Failed(e));
                continue;
            }
        };
        let one = std::pin::pin!(sleep(FRONT_WAIT));
        let miss = match select(std::pin::pin!(read), select(one, all.as_mut())).await {
            Either::Left((Ok(Some(t)), _)) => return Some((i, h, t)),
            Either::Left((Ok(None), _)) => FrontMiss::Closed,
            Either::Left((Err(e), _)) => FrontMiss::Failed(e),
            Either::Right((Either::Left(_), _)) => FrontMiss::Late,
            Either::Right((Either::Right(_), _)) => FrontMiss::OutOfTime,
        };
        close(h);
        let out = matches!(miss, FrontMiss::OutOfTime);
        missed(i, miss);
        if out {
            return None;
        }
    }
    None
}

/// How long `connect()` waits, once the front's banner is written to the client, for a client byte past its version
/// line (F177). OpenSSH sends its version line at once and its key exchange only after it reads the server's; B0-24a d4's
/// four banner timeouts (#870, #871, #2050, #2051) sent their 22-byte version line and nothing more, while their front
/// had written its banner and key exchange (821 bytes) to the edge within 153 ms, so the banner never reached the client
/// [measured, `tests/m6/raw/b024a/d4/ssh-hops.json.gz`]. 10 s is [guess]: the row's slowest session that worked took
/// 8.7 s end to end.
pub const HANDSHAKE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How the client's start of a session went, from `client_past_version`.
#[derive(Debug, PartialEq)]
pub enum ClientStart {
    /// A byte past the version line came: every byte read so far, to forward to the front before the pipes.
    Through(Vec<u8>),
    /// `HANDSHAKE_WAIT` passed first, with this many bytes read.
    Stalled(usize),
    /// The client closed first, with this many bytes read.
    Closed(usize),
}

/// Reads the client with `read` (`None`: it closed) until a byte follows the first `\n`, which ends the SSH version
/// line, racing `HANDSHAKE_WAIT` on `sleep`'s clock.
async fn client_past_version<E, Fut, D>(
    mut read: impl FnMut() -> Fut,
    sleep: impl Fn(std::time::Duration) -> D,
) -> std::result::Result<ClientStart, E>
where
    Fut: std::future::Future<Output = std::result::Result<Option<Vec<u8>>, E>>,
    D: std::future::Future<Output = ()>,
{
    use futures_util::future::{Either, select};
    let mut deadline = std::pin::pin!(sleep(HANDSHAKE_WAIT));
    let mut seen = Vec::new();
    loop {
        match select(std::pin::pin!(read()), deadline.as_mut()).await {
            Either::Left((Ok(Some(chunk)), _)) => seen.extend_from_slice(&chunk),
            Either::Left((Ok(None), _)) => return Ok(ClientStart::Closed(seen.len())),
            Either::Left((Err(e), _)) => return Err(e),
            Either::Right(_) => return Ok(ClientStart::Stalled(seen.len())),
        }
        if seen.iter().position(|&b| b == b'\n').is_some_and(|i| i + 1 < seen.len()) {
            return Ok(ClientStart::Through(seen));
        }
    }
}

/// The client's next chunk from `reader`, or `None` when it closed.
async fn read_chunk(reader: &JsValue) -> Result<Option<Vec<u8>>> {
    let r = wait(call(reader, "read", &[])?).await?;
    let value = Reflect::get(&r, &"value".into())?;
    if Reflect::get(&r, &"done".into())?.is_truthy() || value.is_undefined() {
        return Ok(None);
    }
    Ok(Some(value.unchecked_into::<Uint8Array>().to_vec()))
}

/// The order the sites' fronts are tried in: the active sites, from one picked by the time so sessions spread over
/// the fronts [guess], then the rest in turn.
pub fn order(sites: &[graftyard_types::Site], now_ms: u64) -> Vec<&graftyard_types::Site> {
    let active: Vec<_> = sites.iter().filter(|s| !s.spare).collect();
    let n = active.len().max(1);
    let start = (now_ms as usize) % n;
    active.iter().cycle().skip(start).take(active.len()).copied().collect()
}

#[event(connect)]
async fn connect(socket: worker_sys::Socket, env: Env, _ctx: Context) -> Result<()> {
    graftyard_lookup::abort::install();
    let client: JsValue = socket.into();
    if env.var("SSH_OPTION").map(|v| v.to_string()).ok().as_deref() != Some("on") {
        let _ = call(&client, "close", &[]);
        return Ok(());
    }
    let sites: graftyard_types::SiteTable = serde_json::from_str(&env.var("GRAFTYARD_SITES")?.to_string())?;
    let order = order(&sites.0, js_sys::Date::now() as u64);
    let front = first_front(
        order.len(),
        |i| dial(&env, order[i]).map(|sock| (sock.clone(), banner(sock))),
        |sock| {
            let _ = call(&sock, "close", &[]);
        },
        |i, miss| match miss {
            FrontMiss::Closed => console_error!("ssh: site {}'s front closed before its banner", order[i].id.0),
            FrontMiss::Failed(e) => console_error!("ssh: site {}'s front: {e}", order[i].id.0),
            FrontMiss::Late => {
                console_error!("ssh: site {}'s front gave no banner in {} s", order[i].id.0, FRONT_WAIT.as_secs())
            }
            FrontMiss::OutOfTime => console_error!(
                "ssh: site {}'s front gave no banner before the {} s bound",
                order[i].id.0,
                FRONTS_WAIT.as_secs()
            ),
        },
        worker::Delay::from,
    )
    .await;
    let Some((i, front, banner)) = front else {
        console_error!("ssh: no site's front answered");
        let _ = call(&client, "close", &[]);
        return Ok(());
    };
    let writer = call(&Reflect::get(&client, &"writable".into())?, "getWriter", &[])?;
    wait(call(&writer, "write", &[banner.into()])?).await?;
    call(&writer, "releaseLock", &[])?;
    // F177: a client that sends nothing past its version line never got the banner; close both ends at
    // HANDSHAKE_WAIT, with a line that says so, rather than hold the front until the client gives up.
    let reader = call(&Reflect::get(&client, &"readable".into())?, "getReader", &[])?;
    let start = client_past_version(|| read_chunk(&reader), worker::Delay::from).await;
    let _ = call(&reader, "releaseLock", &[]);
    let first = match start {
        Ok(ClientStart::Through(bytes)) => bytes,
        end => {
            if let Ok(ClientStart::Stalled(n)) = end {
                console_error!(
                    "ssh: site {}: the client sent nothing past its version line in {} s ({n} bytes); closed",
                    order[i].id.0,
                    HANDSHAKE_WAIT.as_secs()
                );
            }
            let _ = call(&front, "close", &[]);
            let _ = call(&client, "close", &[]);
            return Ok(());
        }
    };
    let to_front = call(&Reflect::get(&front, &"writable".into())?, "getWriter", &[])?;
    wait(call(&to_front, "write", &[Uint8Array::from(first.as_slice()).into()])?).await?;
    call(&to_front, "releaseLock", &[])?;
    let pipe = |from: &JsValue, to: &JsValue| -> Result<JsFuture> {
        let p = call(&Reflect::get(from, &"readable".into())?, "pipeTo", &[Reflect::get(to, &"writable".into())?])?;
        Ok(JsFuture::from(js_sys::Promise::from(p)))
    };
    let (up, down) = (pipe(&client, &front)?, pipe(&front, &client)?);
    // Either direction may end with an error when the other side resets; the session is over either way.
    let _ = futures_util::future::join(up, down).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use graftyard_types::{Region, Site, SiteId, SiteLink};

    use super::{FrontMiss, first_front, front_path, order};

    fn site(id: u8, spare: bool) -> Site {
        Site {
            id: SiteId(id),
            script: format!("s{id}"),
            account: "a".into(),
            region: Region::Enam,
            jurisdiction: None,
            bucket: format!("b{id}"),
            release: None,
            link: SiteLink::Binding { member_class: "Member".into() },
            spare,
        }
    }

    /// Every active site is tried once, starting from a different one as time moves; a spare site holds no front.
    #[test]
    fn every_active_front_is_tried_once_from_a_moving_start() {
        let sites = [site(1, false), site(2, true), site(3, false), site(4, false)];
        let ids = |now| order(&sites, now).iter().map(|s| s.id.0).collect::<Vec<_>>();
        assert_eq!(ids(0), [1, 3, 4]);
        assert_eq!(ids(1), [3, 4, 1]);
        assert_eq!(ids(5), [4, 1, 3]);
        assert!(order(&[], 7).is_empty());
    }

    /// A test front: what it does, at how many ms after it is dialed.
    #[derive(Clone, Copy)]
    enum Front {
        Banner(u64),
        /// Closes with no byte (a cold or draining front).
        Closes(u64),
        /// Its socket fails (a front destroyed mid-wait, as kill 28 destroyed site a's under #5576 and #5578).
        Dies(u64),
        Silent,
    }

    /// Runs `first_front` on a clock over `fronts`. Returns the front served and the ms then (or `None` and the ms
    /// the search gave up), each miss, and the fronts closed.
    type Search = (Option<usize>, u64, Vec<(usize, FrontMiss<()>)>, Vec<usize>);
    fn search(fronts: &[Front]) -> Search {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;
        use std::time::Duration;

        use futures_util::FutureExt;

        // Ready once the clock reaches its time; wakes itself while pending.
        struct At(Rc<Cell<u64>>, u64);
        impl std::future::Future for At {
            type Output = ();
            fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<()> {
                if self.0.get() >= self.1 {
                    return std::task::Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        }
        let clock = Rc::new(Cell::new(0u64));
        let (missed, closed) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        // Each front's answer time is fixed when it is dialed.
        let open = |i: usize| {
            let at = |ms| At(clock.clone(), clock.get() + ms);
            let step = match fronts[i] {
                Front::Banner(ms) => Some((at(ms), Ok(Some("SSH-2.0-graftyard_2")))),
                Front::Closes(ms) => Some((at(ms), Ok(None))),
                Front::Dies(ms) => Some((at(ms), Err(()))),
                Front::Silent => None,
            };
            Ok::<_, ()>((i, async move {
                let Some((at, out)) = step else { return std::future::pending().await };
                at.await;
                out
            }))
        };
        let sleep = |d: Duration| At(clock.clone(), clock.get() + d.as_millis() as u64);
        let mut f = Box::pin(first_front(
            fronts.len(),
            open,
            |i| closed.borrow_mut().push(i),
            |i, m| missed.borrow_mut().push((i, m)),
            sleep,
        ));
        for _ in 0..60_000 {
            if let Some(r) = f.as_mut().now_or_never() {
                drop(f);
                return (
                    r.map(|(i, h, _)| {
                        assert_eq!(i, h);
                        i
                    }),
                    clock.get(),
                    missed.into_inner(),
                    closed.into_inner(),
                );
            }
            clock.set(clock.get() + 1);
        }
        panic!("the search never ended");
    }

    /// F170: B0-24a's push #4736 waited 30 s on one front that never sent its banner while the others served. A
    /// front that never answers now costs at most 10 s before the next in `order`, and the whole search ends inside
    /// a 30 s `ConnectTimeout`.
    #[test]
    fn a_front_that_never_answers_costs_ten_seconds_and_the_session_takes_the_next() {
        use Front::*;
        use FrontMiss::*;
        // #4736's shape: the first front silent, the second answering in 3 s.
        assert_eq!(search(&[Silent, Banner(3_000), Banner(100)]), (Some(1), 13_000, vec![(0, Late)], vec![0]));
        // A front that closes with no byte is passed at once, as before.
        assert_eq!(search(&[Closes(40), Banner(2_000)]), (Some(1), 2_040, vec![(0, Closed)], vec![0]));
        // Every front silent: two get 10 s each, the third the 7 s left, and the client is let go at 27 s.
        assert_eq!(
            search(&[Silent, Silent, Silent]),
            (None, 27_000, vec![(0, Late), (1, Late), (2, OutOfTime)], vec![0, 1, 2])
        );
        // The bound ends the search even with a front left untried.
        assert_eq!(
            search(&[Silent, Silent, Silent, Banner(100)]),
            (None, 27_000, vec![(0, Late), (1, Late), (2, OutOfTime)], vec![0, 1, 2])
        );
        // Silent, then closed, then a banner at 6.5 s: inside the bound, served.
        assert_eq!(
            search(&[Silent, Closes(500), Banner(6_500)]),
            (Some(2), 17_000, vec![(0, Late), (1, Closed)], vec![0, 1])
        );
    }

    /// A front that dies while the edge waits on it is a miss like any other: its socket is closed and the next front
    /// in `order` serves, and when no front is left the search ends and `connect()` closes the client. B0-24a's #5576
    /// and #5578 waited 22 s and 16 s on site a's silent front until kill 28 destroyed it, and their clients then
    /// waited out their own 30 s: under `first_front` they had left that front at 10 s.
    #[test]
    fn a_front_that_dies_mid_wait_is_passed_and_the_next_serves() {
        use Front::*;
        use FrontMiss::*;
        // #5576's shape: a silent front that would die at 16 s is left at 10 s, before it dies.
        assert_eq!(search(&[Dies(16_000), Banner(3_000)]), (Some(1), 13_000, vec![(0, Late)], vec![0]));
        // A front that dies inside the 10 s is passed when it dies, not at 10 s.
        assert_eq!(search(&[Dies(6_000), Banner(3_000)]), (Some(1), 9_000, vec![(0, Failed(()))], vec![0]));
        // Every front dies: each is passed as it dies and the search ends with no front, which closes the client.
        assert_eq!(
            search(&[Dies(4_000), Dies(5_000), Closes(1_000)]),
            (None, 10_000, vec![(0, Failed(())), (1, Failed(())), (2, Closed)], vec![0, 1, 2])
        );
    }

    /// The race cuts no slow but healthy front: one whose banner comes at 9 s, as a slow cold start's might, serves,
    /// and so does the third front at the end of the bound.
    #[test]
    fn a_front_that_answers_at_nine_seconds_still_serves() {
        use Front::*;
        use FrontMiss::*;
        assert_eq!(search(&[Banner(9_000), Banner(100)]), (Some(0), 9_000, vec![], vec![]));
        assert_eq!(search(&[Silent, Silent, Banner(6_900)]), (Some(2), 26_900, vec![(0, Late), (1, Late)], vec![0, 1]));
    }

    /// Runs `client_past_version` on a clock over a client that sends each chunk at its absolute ms (`None`: it
    /// closes) and then nothing. Returns the outcome and the ms it came at.
    fn client(script: &[(u64, Option<&[u8]>)]) -> (super::ClientStart, u64) {
        use std::cell::Cell;
        use std::rc::Rc;
        use std::time::Duration;

        use futures_util::FutureExt;

        struct At(Rc<Cell<u64>>, u64);
        impl std::future::Future for At {
            type Output = ();
            fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<()> {
                if self.0.get() >= self.1 {
                    return std::task::Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            }
        }
        let clock = Rc::new(Cell::new(0u64));
        let next = Cell::new(0usize);
        let read = || {
            let step = script.get(next.get()).map(|&(at, chunk)| (At(clock.clone(), at), chunk.map(<[u8]>::to_vec)));
            next.set(next.get() + 1);
            async move {
                let Some((at, chunk)) = step else { return std::future::pending().await };
                at.await;
                Ok::<_, ()>(chunk)
            }
        };
        let sleep = |d: Duration| At(clock.clone(), clock.get() + d.as_millis() as u64);
        let mut f = Box::pin(super::client_past_version(read, sleep));
        for _ in 0..60_000 {
            if let Some(r) = f.as_mut().now_or_never() {
                return (r.unwrap(), clock.get());
            }
            clock.set(clock.get() + 1);
        }
        panic!("the wait never ended");
    }

    /// F177: B0-24a d4's #870/#871/#2050/#2051 sent OpenSSH's version line and nothing more, because the front's banner
    /// never reached them. The edge now closes such a session at 10 s, and lets through every client that sends
    /// anything past its version line, with every byte it sent, the version line included.
    #[test]
    fn a_client_that_sends_only_its_version_line_is_closed_at_ten_seconds() {
        use super::ClientStart::*;
        const V: &[u8] = b"SSH-2.0-OpenSSH_10.6\r\n";
        const KEX: &[u8] = b"\x00\x00\x05\xdc\x0a\x14kexinit";
        // d4's shape: the version line, then silence.
        assert_eq!(client(&[(140, Some(V))]), (Stalled(22), 10_000));
        // A healthy client's key exchange follows its version line: through, with the version line kept.
        assert_eq!(client(&[(140, Some(V)), (190, Some(KEX))]), (Through([V, KEX].concat()), 190));
        // Both in one chunk.
        assert_eq!(client(&[(140, Some(&[V, KEX].concat()))]), (Through([V, KEX].concat()), 140));
        // A slow but healthy client is not cut.
        assert_eq!(client(&[(0, Some(V)), (9_999, Some(KEX))]), (Through([V, KEX].concat()), 9_999));
        // The bound is the session's, not each read's: a version line split over two reads, then silence, ends at
        // 10 s, not 10 s after the second read.
        assert_eq!(client(&[(0, Some(&V[..12])), (6_000, Some(&V[12..]))]), (Stalled(22), 10_000));
        // A split version line is not taken for a byte past it.
        assert_eq!(
            client(&[(0, Some(&V[..12])), (100, Some(&V[12..])), (200, Some(KEX))]),
            (Through([V, KEX].concat()), 200)
        );
        // A client that closes is closed at once, not at the bound.
        assert_eq!(client(&[(140, Some(V)), (3_000, None)]), (Closed(22), 3_000));
    }

    /// A front's call reaches the key lookup and git's three routes, and nothing else the edge serves.
    #[test]
    fn a_front_reaches_only_the_key_lookup_and_git() {
        for p in ["/_graftyard/ssh/key", "/o/r.git/info/refs", "/o/r.git/git-upload-pack", "/o/r/git-receive-pack"] {
            assert!(front_path(p), "{p}");
        }
        for p in ["/api/v3/user", "/api/graftyard/v1/release/entries", "/_bed/kill", "/o/r", "/graphql", "/"] {
            assert!(!front_path(p), "{p}");
        }
    }
}
