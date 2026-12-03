//! The `Audit` consumer on a repository leader (`build/BUILD-PLAN.md`, AM3-WP6; `design/DESIGN.md`, Stack, Basin
//! Pipelines, and "Failure modes", the event pipeline). The pure half is `graftyard_git::audit`; the identity chains'
//! half is `crate::audit`, whose stream binding and `send` this reuses.
//!
//! - **Leader alarm.** From the committed `consumer_cursor(Audit)`, a leading member reads its committed entries, at
//!   most `SCAN_MAX` an alarm, and builds their stream rows (`graftyard_git::audit::stream_rows`): `git.push` with
//!   GHES 3.22's agent fields, and `pull_request.create`. One batch runs at a time per member and leadership, in band,
//!   as `crate::activity`'s do.
//! - **Batch.** The rows go to `AUDIT_STREAM` first, then `ConsumerCursorCmd { Audit }` commits through this member,
//!   so every row reaches the stream at least once, keyed `{chain}:{index}:{slot}`, and a lost batch is sent again
//!   from the cursor by whichever member leads. A range with no rows commits no cursor until it spans
//!   `CURSOR_STRIDE` entries, so the cursor's own entries, and the other consumers' cursors, never chase each other;
//!   the range already scanned without rows is remembered per leadership, so an idle alarm does not read it again.
//! - **Off until enabled.** Only where the site variable `GRAFTYARD_REPO_AUDIT` is `1` and the `AUDIT_STREAM` binding
//!   is present, which a site day sets once every member reads 32.19 (the cursor command). A member that never streams
//!   never moves the cursor.
//!
//! No request path calls the Cloudflare API: the stream and the member are bindings.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use graftyard_git as git;
use graftyard_git::issues::Consumer;
use graftyard_git::watch::ConsumerCursorCmd;
use graftyard_raft::{Index, Role};
use graftyard_types::ChainId;
use worker::wasm_bindgen_futures::spawn_local;
use worker::*;

use crate::family::Repo;
use crate::host::Host;

/// Entries one alarm reads at most [guess].
const SCAN_MAX: u64 = 1_000;
/// A stretch of entries with no row is still passed by a cursor this often, as the identity chains' `Audit` does
/// (`graftyard_identity::audit::CURSOR_STRIDE`) [guess].
const CURSOR_STRIDE: u64 = graftyard_identity::audit::CURSOR_STRIDE;
/// A batch stops adding entries once it holds this many rows [guess].
const ROWS_MAX: usize = 2_000;
/// After a failed round, the alarm comes back in this long.
const RETRY_MS: i64 = 30_000;

/// A member's leadership, `(term, boot)`, and the entry through which its scans found no row, past the cursor.
type Scanned = ((u64, u64), Index);

thread_local! {
    /// Per member object: what its current leadership scanned without finding a row.
    static SCANNED: RefCell<HashMap<String, Scanned>> = RefCell::default();
}

/// Whether this site runs the consumer: `GRAFTYARD_REPO_AUDIT` set to `1`, and the stream bound.
pub fn enabled(env: &Env) -> bool {
    env.var("GRAFTYARD_REPO_AUDIT").is_ok_and(|v| v.to_string() == "1") && crate::audit::stream_on(env)
}

pub async fn on_alarm(h: &Rc<Host<Repo>>) {
    if !enabled(&h.env) {
        return;
    }
    let found = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else { return };
        let ChainId::Repo(_) = c.join.chain else { return };
        let fold = &c.m.group_fold().fold;
        let applied = c.m.state().applied;
        let cursor = git::tiers::consumer_cursor(&*fold.core, Consumer::Audit);
        let key = c.join.me.do_name.to_string();
        let leadership = (c.m.term().0, c.m.boot());
        let scanned = SCANNED.with(|m| m.borrow().get(&key).filter(|(l, _)| *l == leadership).map(|(_, i)| *i));
        let from = scanned.filter(|s| *s > cursor).unwrap_or(cursor);
        if from >= applied {
            return;
        }
        (key, leadership, c.join.chain, cursor, from, Index(applied.0.min(from.0 + SCAN_MAX)))
    };
    let (key, leadership, chain, cursor, from, to) = found;
    if !crate::activity::start(&key, leadership) {
        return;
    }
    let w = Rc::downgrade(h);
    spawn_local(async move {
        let Some(h) = w.upgrade() else { return };
        let r = batch(&h, chain, cursor, from, to).await;
        crate::activity::done(&key);
        match r {
            Ok(Some(through)) => {
                SCANNED.with(|m| m.borrow_mut().insert(key, (leadership, through)));
                if through < to {
                    h.arm_in(0);
                }
            }
            Ok(None) => {
                SCANNED.with(|m| m.borrow_mut().remove(&key));
                h.arm_in(0);
            }
            Err(e) => {
                console_error!("repo audit {chain}: {e}");
                h.arm_in(RETRY_MS);
            }
        }
    });
}

/// Entries `from + 1 ..= to`: their rows sent, then the cursor committed past them. `Ok(Some(through))` when they held
/// no row and spanned under `CURSOR_STRIDE` from the cursor, so nothing was sent or committed; `Ok(None)` once the
/// cursor moved.
async fn batch(h: &Rc<Host<Repo>>, chain: ChainId, cursor: Index, from: Index, to: Index) -> Result<Option<Index>> {
    let es = crate::activity::entries(h, from, to)?;
    let mut rows = Vec::new();
    let mut through = from;
    for e in &es {
        rows.extend(git::audit::stream_rows(chain, e));
        through = e.index;
        if rows.len() >= ROWS_MAX {
            break;
        }
    }
    if h.fold_lost() {
        return Err("the fold is lost".into());
    }
    if rows.is_empty() && through.0 - cursor.0 < CURSOR_STRIDE {
        return Ok(Some(through));
    }
    for part in rows.chunks(crate::audit::STREAM_SEND_MAX) {
        crate::audit::stream_send(&h.env, part).await.map_err(Error::RustError)?;
    }
    let request = crate::activity::rid(&format!("{chain}/audit/{}", through.0));
    let cmd = ConsumerCursorCmd { consumer: Consumer::Audit, through, request };
    crate::activity::commit_here(h, request, git::repo::RepoCmd::ConsumerCursor(cmd)).await?;
    console_log!("repo audit {chain} {}..{} {} rows", cursor.0, through.0, rows.len());
    Ok(None)
}
