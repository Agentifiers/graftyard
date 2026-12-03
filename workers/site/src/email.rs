//! The `Email` consumer hosted (`build/BUILD-PLAN.md`, M7-WP9, BF-80; `design/DESIGN.md`, "Stack", Email Sending "off
//! every core path"). The pure half is `graftyard_git::email`.
//!
//! - **In band, beside `Notify`.** It runs on a repository leader's alarm, as `crate::activity` does, from its own
//!   committed cursor (`consumer_cursor(Email)`, repository format 32.41), at most `BATCH` committed entries at a time.
//!   Its readers and reasons are `inbox::notices`', so mail and the `Inbox` agree on who hears of what.
//! - **Who gets mail.** An account whose `Identity` delivery setting asks for email (`Delivery::Email` or `Both`) and
//!   that has a verified address (`{"email": true}` on its `Identity` leader, format 0x14.5). It is mailed at its first
//!   verified address in address order [inference: the rows keep no primary yet].
//! - **Off every core path.** A send never sits on a commit, a push, or a merge: they commit first and this alarm
//!   reads them after. A send that fails for the service or the install's setup (`SendFailure::Hold`: rate or daily
//!   limit, an outage, a sender not set up) stops the round with the cursor where it was and tries again
//!   `HOLD_MS` later, so a blocked Email Sending delays mail and loses none. A failure that is this message's or this
//!   recipient's (`SendFailure::Skip`) is logged and passed.
//! - **Once.** Each message's `notice_key` goes into this object's `email_sent` table as it is sent, and the batch's
//!   rows leave it once the cursor past them commits, so a batch tried again after a hold sends only what it had not
//!   [inference: a new leader starts with an empty table, so a batch a deposed leader sent part of is sent again in
//!   full, at least once, as `Notify` delivers].
//! - **Off by default**, as `crate::activity` is: only where the site variable `GRAFTYARD_EMAIL` is `1`, which a site
//!   day sets once `FormatsEnable` enabled 32.41 and 0x14.5, with the `EMAIL` send binding, `GRAFTYARD_MAIL_FROM`,
//!   `GRAFTYARD_REPLY_DOMAIN`, and the secret `EMAIL_REPLY_KEY` (64 hex digits, the edge's too).
//!
//! No request path calls the Cloudflare API: the send is the `send_email` binding, the rest Durable Object bindings.

use std::collections::BTreeMap;
use std::rc::Rc;

use graftyard_git as git;
use graftyard_git::email::{Mail, Names, ReplyKey, SendFailure};
use graftyard_git::issues::Consumer;
use graftyard_git::search::RepoInfo;
use graftyard_git::watch::ConsumerCursorCmd;
use graftyard_identity::email::Delivery;
use graftyard_raft::{Index, Role};
use graftyard_types::{AccountId, ChainId};
use serde_json::{Value, json};
use worker::wasm_bindgen_futures::spawn_local;
use worker::*;

use crate::activity::{done, entries, notices_of, own, record_of, rid, start};
use crate::family::Repo;
use crate::host::Host;

/// Entries one batch reads at most [guess], as `crate::activity` reads.
const BATCH: u64 = 100;
/// After a held round (`SendFailure::Hold`), the alarm comes back in this long [guess: a rate limit clears in seconds,
/// an outage in minutes; BF-80 wants mail within 10 minutes of an unblock].
const HOLD_MS: i64 = 30_000;
/// After any other failed round.
const RETRY_MS: i64 = 2_000;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS email_sent (k TEXT PRIMARY KEY, idx INTEGER NOT NULL)";

pub fn enabled(env: &Env) -> bool {
    env.var("GRAFTYARD_EMAIL").is_ok_and(|v| v.to_string() == "1")
}

/// The install's reply key, from the secret `EMAIL_REPLY_KEY` (64 hex digits), which the edge holds too.
pub fn reply_key(env: &Env) -> std::result::Result<ReplyKey, String> {
    let hex = env.secret("EMAIL_REPLY_KEY").map_err(|_| "no EMAIL_REPLY_KEY secret")?.to_string();
    ReplyKey::from_hex(&hex).ok_or_else(|| "EMAIL_REPLY_KEY is not 64 hex digits".into())
}

pub async fn on_alarm(h: &Rc<Host<Repo>>) {
    if !enabled(&h.env) {
        return;
    }
    let found = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else { return };
        let ChainId::Repo(repo) = c.join.chain else { return };
        let fold = &c.m.group_fold().fold;
        if !fold.meta.loaded() {
            return;
        }
        let applied = c.m.state().applied;
        let cursor = git::tiers::consumer_cursor(&*fold.core, Consumer::Email);
        if cursor >= applied {
            return;
        }
        // A new chain's first entries are before its first stored index: start at it, as `activity` does.
        let from = Index(cursor.0.max(fold.first_index().0.saturating_sub(1)));
        let Some(info) = RepoInfo::of(repo, &*fold.core) else { return };
        (format!("{}/email", c.join.me.do_name), (c.m.term().0, c.m.boot()), info, from, applied)
    };
    let (key, leadership, info, from, applied) = found;
    if !start(&key, leadership) {
        return;
    }
    // Armed here, inside the alarm invocation, so `Host::alarm` sets it again before it returns: an idle leader's alarm
    // is otherwise not re-armed, and one armed only from the task below can be lost as the invocation ends. A round
    // that ends sooner arms sooner; one that empties the backlog leaves this alarm to find nothing.
    h.arm_in(HOLD_MS);
    let w = Rc::downgrade(h);
    spawn_local(async move {
        let Some(h) = w.upgrade() else { return };
        let r = round(&h, info, from, applied).await;
        done(&key);
        match r {
            Ok(Round::More) => h.arm_in(0),
            Ok(Round::Done) => {}
            Ok(Round::Held(why)) => {
                console_log!("email {}: held at {}: {why}", info.repo.0.0, from.0);
                h.arm_in(HOLD_MS);
            }
            Err(e) => {
                console_error!("email {}: {e}", info.repo.0.0);
                h.arm_in(RETRY_MS);
            }
        }
    });
}

/// Whether this member's group owes mail (`Family::needs_leader`, so `Host::keep_led` elects a leader for it): the
/// `Email` cursor is behind an entry that is not a consumer's own cursor. Only a leader sends, and a reset leader comes
/// back a follower that no request may reach: in BF-80's block on graft-m7e, 20 held merge notices waited from the
/// unblock until an unrelated fetch elected a leader (`tests/m7/results/m7-wp9-bf80.md`). A gap of more than `OWN_GAP`
/// entries is owed without reading them; a smaller one is read, since the cursor's own entry and `Notify`'s and
/// `Search`'s always follow a finished round.
pub fn leader_due(h: &Rc<Host<Repo>>) -> bool {
    const OWN_GAP: u64 = 8;
    if !enabled(&h.env) {
        return false;
    }
    let (cursor, applied) = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref() else { return false };
        let fold = &c.m.group_fold().fold;
        (git::tiers::consumer_cursor(&*fold.core, Consumer::Email), c.m.state().applied)
    };
    if cursor >= applied {
        return false;
    }
    applied.0 - cursor.0 > OWN_GAP || entries(h, cursor, applied).is_ok_and(|es| !es.iter().all(own))
}

enum Round {
    More,
    Done,
    /// Email Sending refused for a reason that is not the message's: the cursor holds.
    Held(String),
}

/// One account's email rows as its `Identity` leader answers `{"email": true}`.
struct Rows {
    delivery: Delivery,
    verified: Vec<String>,
}

async fn rows_of(env: &Env, a: AccountId) -> std::result::Result<Rows, String> {
    let record = record_of(env, a).await?;
    let (v, _) =
        crate::lookup::call(env, ChainId::Identity(a), &record, "/read", &json!({ "q": { "email": true } })).await?;
    let v = &v["value"];
    Ok(Rows {
        delivery: serde_json::from_value(v["delivery"].clone()).unwrap_or_default(),
        verified: v["verified"].as_array().into_iter().flatten().filter_map(Value::as_str).map(Into::into).collect(),
    })
}

/// One batch: `from + 1 ..= through`.
async fn round(h: &Rc<Host<Repo>>, info: RepoInfo, from: Index, applied: Index) -> Result<Round> {
    let env = &h.env;
    let chain = ChainId::Repo(info.repo);
    let through = Index(applied.0.min(from.0 + BATCH));
    let es = entries(h, from, through)?;
    if es.iter().all(own) {
        return Ok(Round::Done);
    }
    let owed = notices_of(h, info.repo, &es).await?;
    let mut mails: Vec<Mail> = Vec::new();
    for e in &es {
        let for_entry: Vec<(AccountId, Vec<git::inbox::Notice>)> = owed
            .iter()
            .filter_map(|(a, by)| by.iter().find(|(i, _)| *i == e.index).map(|(_, ns)| (*a, ns.clone())))
            .collect();
        if for_entry.is_empty() {
            continue;
        }
        let base = |r: &git::refs::RefName| -> Box<str> {
            let s = String::from_utf8_lossy(r.as_bytes());
            s.strip_prefix("refs/heads/").unwrap_or(&s).into()
        };
        mails.extend(git::email::mails(chain, e, &for_entry, &base));
    }
    if !mails.is_empty() {
        let mut to: BTreeMap<AccountId, String> = BTreeMap::new();
        let mut asked: Vec<AccountId> = Vec::new();
        for m in &mails {
            if asked.contains(&m.account) {
                continue;
            }
            asked.push(m.account);
            let r = rows_of(env, m.account).await.map_err(Error::RustError)?;
            if let (true, Some(addr)) = (r.delivery.email(), r.verified.into_iter().next()) {
                to.insert(m.account, addr);
            }
        }
        let mails: Vec<&Mail> = mails.iter().filter(|m| to.contains_key(&m.account)).collect();
        if !mails.is_empty()
            && let Some(why) = send_all(h, info, &mails, &to).await?
        {
            return Ok(Round::Held(why));
        }
    }
    let request = rid(&format!("{chain}/e/{}", through.0));
    let cmd = ConsumerCursorCmd { consumer: Consumer::Email, through, request };
    crate::activity::commit_here(h, request, git::repo::RepoCmd::ConsumerCursor(cmd)).await?;
    let sql = h.state.storage().sql();
    sql.exec(SCHEMA, None)?;
    sql.exec("DELETE FROM email_sent WHERE idx <= ?", vec![crate::host::i(through.0)])?;
    Ok(if through < applied { Round::More } else { Round::Done })
}

/// Sends each message not already in `email_sent`; `Some(why)` when Email Sending held the batch.
async fn send_all(
    h: &Rc<Host<Repo>>,
    info: RepoInfo,
    mails: &[&Mail],
    to: &BTreeMap<AccountId, String>,
) -> Result<Option<String>> {
    let env = &h.env;
    let key = reply_key(env).map_err(Error::RustError)?;
    let from = env.var("GRAFTYARD_MAIL_FROM").map(|v| v.to_string()).map_err(|_| "no GRAFTYARD_MAIL_FROM")?;
    let reply_domain =
        env.var("GRAFTYARD_REPLY_DOMAIN").map(|v| v.to_string()).map_err(|_| "no GRAFTYARD_REPLY_DOMAIN")?;
    let host = crate::hookseq::api_host(env);
    let record = record_of(env, info.owner).await.map_err(Error::RustError)?;
    let dir = crate::hookseq::directory(h, info.repo, info.owner, &record).await.map_err(Error::RustError)?;
    let at = dir.home.clone().ok_or("no repository name")?;
    let repo = format!("{}/{}", at.owner, at.name);
    let mut logins = dir.logins.clone();
    let binding = env.send_email("EMAIL")?;
    let sql = h.state.storage().sql();
    sql.exec(SCHEMA, None)?;
    for m in mails {
        let k = git::email::notice_key(m);
        let sent = crate::host::rows(&sql, "SELECT 1 FROM email_sent WHERE k = ?", vec![k.clone().into()])?;
        if !sent.is_empty() {
            continue;
        }
        for a in std::iter::once(m.account).chain(m.actor) {
            if let std::collections::btree_map::Entry::Vacant(v) = logins.entry(a.0.0) {
                v.insert(crate::activity::login_of(env, a).await.unwrap_or_else(|_| "ghost".into()));
            }
        }
        let login = logins.get(&m.account.0.0).map_or("ghost", String::as_str);
        let actor = m.actor.and_then(|a| logins.get(&a.0.0)).map_or("ghost", String::as_str);
        let names = Names { host: &host, reply_domain: &reply_domain, repo: &repo, login, actor };
        let built = m.build(&names, &key);
        match git::email::send(&binding, &from, &to[&m.account], &built).await {
            Ok(()) => {
                sql.exec(
                    "INSERT OR IGNORE INTO email_sent (k, idx) VALUES (?, ?)",
                    vec![k.into(), crate::host::i(m.index.0)],
                )?;
            }
            Err((SendFailure::Skip, why)) => console_log!("email {}: skipped {k}: {why}", info.repo.0.0),
            Err((SendFailure::Hold, why)) => return Ok(Some(why)),
        }
    }
    Ok(None)
}
