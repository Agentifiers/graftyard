//! M7-WP9's edge half (`build/BUILD-PLAN.md`, M7-WP9; `decisions/DECISIONS.md`, "`email-templates`"): the routed reply
//! (Email Routing's `email()` event), account mail through Email Sending, the signup, verify, reset and delivery routes
//! under `/_t/ui/`, and RFC 8058's one-click unsubscribe.
//!
//! - **Off by default.** Every route answers as before (404) and a routed reply posts nothing until `FormatsEnable`
//!   enabled Identity 0x14.5 (`IDENTITY_FORMAT_V5`) and the edge has the secret `EMAIL_REPLY_KEY`, so no reply changes
//!   for an install that has not set email up. The reply also needs 32.32, as REST's issue comment does.
//! - **Account mail** (`send_account`) is `graftyard_git::email::account_mail` sent on the `EMAIL` binding from
//!   `GRAFTYARD_MAIL_FROM`. It runs after the commit it reports, in `waitUntil`, so it never sits on a reply: a
//!   failed send is logged, and the person asks again. M7-WP10's sign-in and new-key notices call it too.
//! - **Codes.** A verify or reset link carries 30 base62 characters; the account's `Identity` chain keeps only
//!   `code_hash` of them, issued by the operator before the mail goes and spent by the operator when the link is used
//!   (`EmailOp::Issue` and `EmailOp::Use`), so a link works once and lapses at `expires` on every member.
//! - **The reply's author.** A reply posts as the token's account under a web session the edge mints for this one
//!   comment (`Credential::Session`, never stored): the leader's `check_credential` reads that account's `Account` row
//!   and refuses a suspended account or one signed out after the session's time, exactly as for a browser session. The
//!   edge has already checked the token's tag, Cloudflare's `dmarc=pass`, and that `From` is one of the account's
//!   verified addresses (`Inbound::author`). Its request id is a hash of the message's `Message-ID`, so a redelivered
//!   reply posts once.

use graftyard_git::email::{self as mail, Drop, Inbound, ReplyKey, ReplyToken};
use graftyard_git::issue_ops::IssueOp;
use graftyard_git::issue_ops::call::REPO_FORMAT_ISSUE_COMMENT;
use graftyard_git::issues::{CommentTarget, IssueNumber};
use graftyard_identity::email::{Address, CodeFor, Delivery, EmailCode, EmailOp, RESET_TTL_MS, VERIFY_TTL_MS};
use graftyard_identity::{
    AccountKind, Actor, Credential, IDENTITY_FORMAT_V5, Login, NameKey, Principal, ScopeSet, UserId, WebSessionId,
    account_shard, code_hash, name_shard,
};
use graftyard_types::{AccountId, ChainId, CredentialShard, RequestId, Timestamp, Ulid};
use graftyard_wire::Reply;
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;
use crate::api::unavailable;
use crate::ident::{commit_owner_as, commit_system_as, refused};

const DOC: &str = "graftyard/email";

/// Whether this install has email: Identity 0x14.5 enabled and the reply key set.
pub fn enabled(c: &Ctx<'_>) -> bool {
    c.cfg.enabled.contains(&IDENTITY_FORMAT_V5) && reply_key(c.env).is_some()
}

fn reply_key(env: &Env) -> Option<ReplyKey> {
    ReplyKey::from_hex(&env.secret("EMAIL_REPLY_KEY").ok()?.to_string())
}

pub(crate) const OPERATOR: CredentialShard = CredentialShard::NONE;

/// Each command these routes commit has its own request id: a signup commits several on one chain (three on its
/// `Names` account shard, four on its `Identity`), and a leader takes an id it already holds as a retry of that one,
/// so a shared id commits only the first (graft-m7e's first signups, `tests/m7/results/m7-wp9-bf80.md`). `commit_as`
/// still re-sends each under its own id after a miss.
pub(crate) fn rid() -> RequestId {
    RequestId(Ulid::new(crate::now(), crate::rand10()))
}

// ---- account mail ----

/// Sends an account message to `to` after the reply, from `GRAFTYARD_MAIL_FROM` on the `EMAIL` binding: the seam
/// M7-WP10's notices use. A send that fails is logged; nothing waits on it.
pub fn send_account(c: &Ctx<'_>, to: &str, t: mail::Template, subject: &str, vars: &[(&str, &str)]) {
    let built = mail::account_mail(t, subject, vars);
    let (env, to) = (c.env.clone(), to.to_owned());
    c.ctx.wait_until(async move {
        let Ok(from) = env.var("GRAFTYARD_MAIL_FROM").map(|v| v.to_string()) else {
            console_error!("mail: no GRAFTYARD_MAIL_FROM; {} not sent", built.headers[1].1);
            return;
        };
        let binding = match env.send_email("EMAIL") {
            Ok(b) => b,
            Err(e) => return console_error!("mail: no EMAIL binding: {e}"),
        };
        if let Err((_, why)) = mail::send(&binding, &from, &to, &built).await {
            console_error!("mail: {} not sent: {why}", built.headers[1].1);
        }
    });
}

/// 30 base62 characters from the isolate's CSPRNG: a link's code, of which only `code_hash` is stored.
fn new_code() -> String {
    const A: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut s = String::with_capacity(30);
    while s.len() < 30 {
        for b in crate::rand10() {
            // 248 = 4 * 62: drawing below it keeps the characters uniform.
            if b < 248 && s.len() < 30 {
                s.push(A[(b % 62) as usize] as char);
            }
        }
    }
    s
}

/// `ms` in words for a template's `{{expires}}`.
fn words(ms: u64) -> String {
    match ms / 3_600_000 {
        1 => "1 hour".into(),
        h => format!("{h} hours"),
    }
}

/// Commits `op` on `account`'s `Identity` chain as the operator; `Err` is the reply, `Ok(Some(e))` a refusal.
async fn identity_op(
    c: &Ctx<'_>,
    account: AccountId,
    cred: CredentialShard,
    op: EmailOp,
) -> std::result::Result<Option<String>, Reply> {
    let cmd = json!({ "cred": cred, "op": { "Email": op } });
    let done = commit_owner_as(c, ChainId::Identity(account), account, rid(), cmd).await?;
    Ok(refused(&done))
}

/// Issues a code for `code` on `account` and mails its link to `to` with `template`.
async fn issue_and_send(
    c: &Ctx<'_>,
    account: AccountId,
    login: &str,
    to: &Address,
    code: CodeFor,
) -> std::result::Result<(), Reply> {
    let secret = new_code();
    let (ttl, path, t, subject) = match &code {
        CodeFor::Verify(_) => (VERIFY_TTL_MS, "verify", mail::VERIFY, "Confirm your email address"),
        CodeFor::Reset => (RESET_TTL_MS, "reset", mail::RESET, "Reset your Graftyard password"),
    };
    let expires = Timestamp(crate::now().0 + ttl);
    let op = EmailOp::Issue { hash: code_hash(secret.as_bytes()), code: EmailCode { code, expires } };
    if let Some(e) = identity_op(c, account, OPERATOR, op).await? {
        return Err(unavailable(&format!("the {path} code was refused: {e}")));
    }
    let link = format!("https://{}/login/{path}?account={}&code={secret}", c.cfg.host, account.0.0);
    let vars = [
        ("login", login),
        ("email", to.as_str()),
        ("link", link.as_str()),
        ("expires", &words(ttl)),
        ("host", c.cfg.host.as_str()),
    ];
    send_account(c, to.as_str(), t, subject, &vars);
    Ok(())
}

// ---- the routes ----

/// The routes under `/_t/ui/` this module answers, or `None` for another path or before email is set up.
pub async fn ui_route(c: &Ctx<'_>, req: &mut Request, segs: &[&str]) -> Result<Option<Reply>> {
    if !enabled(c) {
        return Ok(None);
    }
    let method = req.method();
    let r = match (&method, segs) {
        (Method::Post, ["signup"]) => signup(c, req).await?,
        (Method::Post, ["login", "verify"]) => verify(c, req).await?,
        (Method::Post, ["login", "reset"]) => reset_request(c, req).await?,
        (Method::Put, ["login", "reset"]) => reset(c, req).await?,
        (Method::Post, ["settings", "emails", "verify"]) => resend(c, req).await?,
        (Method::Get | Method::Put, ["settings", "delivery"]) => delivery(c, req).await?,
        _ => return Ok(None),
    };
    Ok(Some(r))
}

fn field_error(field: &'static str, code: &'static str, message: &str) -> Reply {
    let e = graftyard_wire::FieldError { resource: "User", field, code };
    Reply::json(422, graftyard_wire::validation_error(message, DOC, &[e]))
}

/// `POST /_t/ui/signup` with `{login, email, password}`: the login claim (the commit point, which assigns the account),
/// the signup's follow-ups (`identity::edge::after_signup`), the account's `Authz` opened, the unverified address,
/// the password, and the verify mail. 201 `{login, email}`. The account cannot sign in until an address is verified
/// (BF-81's "usable only after verification"): `ui::sign_in` refuses an account whose addresses are all unverified, and
/// with no session or token it can do nothing else.
async fn signup(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    // Managed: signups per source address and autonomous system (`crate::rate::signup_spent`), before any read.
    if let Some(retry) = crate::rate::signup_spent(c, req).await {
        return Ok(Reply::secondary_rate_limit(u32::try_from(retry).unwrap_or(u32::MAX)));
    }
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let Ok(login) = Login::parse(b["login"].as_str().unwrap_or_default().trim()) else {
        return Ok(field_error("login", "invalid", "Username may only contain letters, digits, and single hyphens"));
    };
    if login.key().is_reserved() {
        return Ok(field_error("login", "unavailable", "Username is unavailable"));
    }
    let Some(email) = Address::parse(b["email"].as_str().unwrap_or_default()) else {
        return Ok(field_error("email", "invalid", "Email is invalid"));
    };
    let password = b["password"].as_str().unwrap_or_default();
    if password.chars().count() < graftyard_identity::password::PASSWORD_MIN {
        return Ok(field_error("password", "too_short", "Password must be at least 8 characters"));
    }
    // An address another account verified is taken (`ClaimEmail` is unique install-wide).
    let digest = graftyard_identity::email::email_digest(&email);
    let held =
        crate::system_read(c, ChainId::Names(name_shard(&NameKey::Email(digest))), json!({ "email": digest.hex() }))
            .await
            .map_err(Error::RustError)?;
    if !held["email"].is_null() {
        return Ok(field_error("email", "taken", "Email is already in use"));
    }
    let account = match open_account(c, &login, AccountKind::User).await {
        Ok(Some(a)) => a,
        Ok(None) => return Ok(field_error("login", "taken", "Username is already taken")),
        Err(x) => return Ok(x),
    };
    if let Some(e) = identity_op(c, account, OPERATOR, EmailOp::Add(email.clone()))
        .await
        .unwrap_or_else(|_| Some("unavailable".into()))
    {
        return Ok(unavailable(&format!("the address was refused: {e}")));
    }
    let hash = crate::ui::new_password_hash(password);
    let set = json!({ "cred": OPERATOR, "op": { "SetPassword": { "hash": hash } } });
    match commit_owner_as(c, ChainId::Identity(account), account, rid(), set).await {
        Ok(d) if refused(&d).is_none() => {}
        Ok(d) => return Ok(unavailable(&format!("the password was refused: {}", d["refused"]["err"]))),
        Err(x) => return Ok(x),
    }
    if let Err(x) = issue_and_send(c, account, login.as_str(), &email, CodeFor::Verify(email.clone())).await {
        return Ok(x);
    }
    Ok(Reply::json(201, json!({ "login": login.as_str(), "email": email.as_str() })))
}

/// Opens an account under `login`: the login claim (the commit point, which assigns the account), the signup's
/// follow-ups (`identity::edge::after_signup`), and the account's `Authz` opened as `kind`. `Ok(None)` when the login is
/// taken. Each command has its own request id (`rid`). A site admin's `POST /admin/users` and `POST /admin/organizations`
/// take the same steps (`crate::enterprise_admin`).
pub(crate) async fn open_account(
    c: &Ctx<'_>,
    login: &Login,
    kind: AccountKind,
) -> std::result::Result<Option<AccountId>, Reply> {
    // The commit point: `ClaimLogin` with no account takes the shard's next id.
    let claim = json!({ "cred": OPERATOR, "op": { "ClaimLogin": { "login": login, "kind": kind, "account": null } } });
    let done = commit_system_as(c, ChainId::Names(name_shard(&NameKey::Login(login.key()))), rid(), claim).await?;
    if refused(&done).as_deref() == Some("Taken") {
        return Ok(None);
    }
    let Some(account) =
        done.pointer("/ok/out/Account").and_then(Value::as_i64).map(|a| AccountId(graftyard_types::DbId(a)))
    else {
        return Err(unavailable(&format!("the login claim did not commit: {done}")));
    };
    let install = graftyard_identity::install_account();
    let default = match crate::placement(c, install).await {
        Ok(Some(r)) => r,
        Ok(None) => return Err(unavailable("the install account has no placement record")),
        Err(e) => return Err(unavailable(&e)),
    };
    // The `Names` steps in order (`InitPlacement` writes the record both owner chains are created under), then a
    // user's `Identity` step and the `Authz` `Open` at once: neither reads the other, and each creates its own group
    // (F215, `decisions/DECISIONS.md`, "`signup-groups`").
    let mut identity = None;
    for step in graftyard_identity::edge::after_signup(account, login, kind, crate::now(), &default) {
        let (chain, cmd) = match step {
            graftyard_identity::finish::Step::Names(chain, cmd) => (chain, serde_json::to_value(&cmd)),
            graftyard_identity::finish::Step::Identity(chain, cmd) => {
                identity = Some((chain, serde_json::to_value(&cmd).map_err(|e| unavailable(&e.to_string()))?));
                continue;
            }
            _ => unreachable!("a signup's follow-ups are Names and Identity steps"),
        };
        let cmd = cmd.map_err(|e| unavailable(&e.to_string()))?;
        let done = commit_system_as(c, chain, rid(), cmd).await?;
        if refused(&done).is_some_and(|e| e != "RecordExists") {
            return Err(unavailable(&format!("the {chain} step was refused: {}", done["refused"]["err"])));
        }
    }
    let create = async {
        let Some((chain, cmd)) = identity else { return Ok(()) };
        let done = commit_owner_as(c, chain, account, rid(), cmd).await?;
        if refused(&done).is_some_and(|e| e != "RecordExists") {
            return Err(unavailable(&format!("the {chain} step was refused: {}", done["refused"]["err"])));
        }
        Ok(())
    };
    let open = async {
        let open = json!({ "cred": OPERATOR, "op": { "Open": { "kind": kind, "enterprise": null } } });
        let done = commit_owner_as(c, ChainId::Authz(account), account, rid(), open).await?;
        if refused(&done).is_some_and(|e| e != "AlreadyOpened") {
            return Err(unavailable(&format!("the account's Authz was refused: {}", done["refused"]["err"])));
        }
        Ok(())
    };
    let (created, opened) = futures_util::future::join(create, open).await;
    created?;
    opened?;
    Ok(Some(account))
}

/// The code and account a link's page posts: `{account, code}`.
fn link_of(b: &Value) -> Option<(AccountId, [u8; 32])> {
    let a = b["account"].as_i64().or_else(|| b["account"].as_str()?.parse().ok())?;
    let code = b["code"].as_str().filter(|c| c.len() == 30 && c.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    Some((AccountId(graftyard_types::DbId(a)), code_hash(code.as_bytes())))
}

/// `POST /_t/ui/login/verify` with `{account, code}`: spends the verify code, which verifies its address; claims the
/// address on `Names` (`ClaimEmail`, which `Invitee::Email` invitations read). 200
/// `{login, email}`; 410 for a code that is spent, lapsed, or not this account's.
async fn verify(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let gone = || Reply::error(410, "This link has expired or was already used.", DOC);
    let Some((account, hash)) = link_of(&b) else { return Ok(gone()) };
    // The address the code names, before it is spent: the fold keeps unspent codes only.
    let addr = match crate::ui::identity_fold(c, account).await {
        Ok(Some(f)) => match f.email().code(&hash, crate::now()) {
            Some(EmailCode { code: CodeFor::Verify(a), .. }) => a.clone(),
            _ => return Ok(gone()),
        },
        Ok(None) => return Ok(gone()),
        Err(e) => return Ok(unavailable(&e)),
    };
    match identity_op(c, account, OPERATOR, EmailOp::Use { hash, password: None }).await {
        Ok(None) => {}
        Ok(Some(_)) => return Ok(gone()),
        Err(x) => return Ok(x),
    }
    let digest = graftyard_identity::email::email_digest(&addr);
    let claim = json!({ "cred": OPERATOR, "op": { "ClaimEmail": { "email": digest, "account": account } } });
    match commit_system_as(c, ChainId::Names(name_shard(&NameKey::Email(digest))), rid(), claim).await {
        Ok(d) if refused(&d).is_none() => {}
        // Another account verified it first: this account keeps its verified row, but not the invitation claim.
        Ok(d) if refused(&d).as_deref() == Some("Taken") => {}
        Ok(d) => return Ok(unavailable(&format!("the address claim was refused: {}", d["refused"]["err"]))),
        Err(x) => return Ok(x),
    }
    let login = crate::ident::login(c, account).await.unwrap_or_default();
    Ok(Reply::json(200, json!({ "login": login, "email": addr.as_str() })))
}

/// `POST /_t/ui/login/reset` with `{login}` (a login or a verified address): mails a reset link to the account's first
/// verified address. Always 202, so the reply says nothing about which accounts exist.
async fn reset_request(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let who = b["login"].as_str().unwrap_or_default().trim().to_owned();
    let accepted = Reply::json(202, json!({}));
    let account = match Address::parse(&who) {
        Some(a) => {
            let d = graftyard_identity::email::email_digest(&a);
            let v = crate::system_read(c, ChainId::Names(name_shard(&NameKey::Email(d))), json!({ "email": d.hex() }))
                .await
                .map_err(Error::RustError)?;
            v["email"].as_i64().map(|a| AccountId(graftyard_types::DbId(a)))
        }
        None => crate::ident::account_of(c, &who)
            .await
            .map_err(Error::RustError)?
            .and_then(|(a, k)| (k == AccountKind::User).then_some(a)),
    };
    let Some(account) = account else { return Ok(accepted) };
    let f = match crate::ui::identity_fold(c, account).await {
        Ok(Some(f)) => f,
        Ok(None) => return Ok(accepted),
        Err(e) => return Ok(unavailable(&e)),
    };
    let login = crate::ident::login(c, account).await.unwrap_or_default();
    let Some(first) = f.email().verified().next().cloned() else { return Ok(accepted) };
    if let Err(x) = issue_and_send(c, account, &login, &first, CodeFor::Reset).await {
        return Ok(x);
    }
    Ok(accepted)
}

/// `PUT /_t/ui/login/reset` with `{account, code, password}`: spends the reset code and sets the password in one entry,
/// then signs the account's other sessions out (`sessions_not_before`). 204; 410 for a spent or lapsed code.
async fn reset(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let Some((account, hash)) = link_of(&b) else {
        return Ok(Reply::error(410, "This link has expired or was already used.", DOC));
    };
    let password = b["password"].as_str().unwrap_or_default();
    if password.chars().count() < graftyard_identity::password::PASSWORD_MIN {
        return Ok(field_error("password", "too_short", "Password must be at least 8 characters"));
    }
    let hash_pw = crate::ui::new_password_hash(password);
    let op = EmailOp::Use { hash, password: Some(graftyard_identity::email::Secret(hash_pw.into())) };
    match identity_op(c, account, OPERATOR, op).await {
        Ok(None) => {}
        Ok(Some(_)) => return Ok(Reply::error(410, "This link has expired or was already used.", DOC)),
        Err(x) => return Ok(x),
    }
    let row = crate::system_read(c, ChainId::Names(account_shard(account)), json!({ "account": account.0.0 }))
        .await
        .map_err(Error::RustError)?;
    let suspended = row["account"]["suspended"].as_bool().unwrap_or(false);
    let put = json!({ "cred": OPERATOR, "op": { "PutAccount": { "id": account, "suspended": suspended, "sessions_not_before": crate::now() } } });
    if let Err(x) = commit_system_as(c, ChainId::Names(account_shard(account)), rid(), put).await {
        return Ok(x);
    }
    Ok(Reply::empty(204))
}

/// The signed-in user, or the reply to send.
async fn me(c: &Ctx<'_>, req: &Request) -> Result<std::result::Result<(Principal, AccountId), Reply>> {
    Ok(match crate::authenticate(c, req).await? {
        Some(p) => match p.actor {
            Actor::User(u) => Ok((p, u.0)),
            _ => Err(Reply::error(403, "Only a user has email settings", DOC)),
        },
        None => Err(Reply::error(401, "Requires authentication", DOC)),
    })
}

/// `POST /_t/ui/settings/emails/verify` with `{email}` (the emails page's "Resend"): a new verify link for one of the
/// account's own unverified addresses. 202 `{email}`.
async fn resend(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let (_, account) = match me(c, req).await? {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let Some(email) = Address::parse(b["email"].as_str().unwrap_or_default()) else {
        return Ok(field_error("email", "invalid", "That address is not on your account"));
    };
    let f = match crate::ui::identity_fold(c, account).await {
        Ok(Some(f)) => f,
        Ok(None) => return Ok(Reply::not_found()),
        Err(e) => return Ok(unavailable(&e)),
    };
    match f.email().addresses.get(&email) {
        None => return Ok(field_error("email", "invalid", "That address is not on your account")),
        Some(r) if r.verified.is_some() => {
            return Ok(field_error("email", "already_verified", "That address is already verified"));
        }
        Some(_) => {}
    }
    let login = crate::ident::login(c, account).await.unwrap_or_default();
    if let Err(x) = issue_and_send(c, account, &login, &email, CodeFor::Verify(email.clone())).await {
        return Ok(x);
    }
    Ok(Reply::json(202, json!({ "email": email.as_str() })))
}

/// `GET` and `PUT /_t/ui/settings/delivery` with `{delivery: "Web" | "Email" | "Both"}`: where notifications go.
async fn delivery(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let (who, account) = match me(c, req).await? {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    if req.method() == Method::Put {
        let b: Value = req.json().await.unwrap_or(Value::Null);
        let Ok(d) = serde_json::from_value::<Delivery>(b["delivery"].clone()) else {
            return Ok(field_error("delivery", "invalid", "delivery is Web, Email, or Both"));
        };
        match identity_op(c, account, who.credential_shard(), EmailOp::SetDelivery(d)).await {
            Ok(None) => {}
            Ok(Some(e)) => return Ok(Reply::error(403, &format!("refused: {e}"), DOC)),
            Err(x) => return Ok(x),
        }
    }
    match crate::ui::identity_fold(c, account).await {
        Ok(Some(f)) => {
            let e = f.email();
            let verified: Vec<&str> = e.verified().map(Address::as_str).collect();
            Ok(Reply::json(200, json!({ "delivery": e.delivery, "verified": verified })))
        }
        Ok(None) => Ok(Reply::not_found()),
        Err(e) => Ok(unavailable(&e)),
    }
}

/// `POST /notifications/unsubscribe/{token}`: RFC 8058's one-click unsubscribe, which a mail client sends with
/// `List-Unsubscribe=One-Click`, and the confirm button below. The token's account stops hearing of the token's thread
/// (`EmailOp::Unsubscribe`, the operator's, once the tag checks). A `GET`, the footer link a person clicks, only shows
/// that button: a mail scanner that opens every link must not unsubscribe anyone.
pub async fn unsubscribe(c: &Ctx<'_>, req: &Request, token: &str) -> Result<Option<Response>> {
    if !enabled(c) {
        return Ok(None);
    }
    let key = reply_key(c.env).expect("enabled");
    let Some(t) = ReplyToken::decode(token, &key) else {
        return Ok(Some(page(c, 404, "This unsubscribe link is not valid.", false)?));
    };
    if req.method() == Method::Get {
        return Ok(Some(page(
            c,
            200,
            "Stop email about this thread? You will still hear of it if someone mentions you.",
            true,
        )?));
    }
    match identity_op(c, t.account, OPERATOR, EmailOp::Unsubscribe(t.thread)).await {
        Ok(None) => {}
        Ok(Some(e)) => {
            return Ok(Some(page(c, 503, &format!("Unsubscribing did not commit ({e}). Try again."), false)?));
        }
        Err(x) => return Ok(Some(crate::agents::respond(c, x)?)),
    }
    Ok(Some(page(
        c,
        200,
        "You are unsubscribed from this thread. You will not get email about it unless someone mentions you.",
        false,
    )?))
}

/// A small page in graftyard.com's colours: the unsubscribe confirmation, with its POST button when `confirm`.
fn page(c: &Ctx<'_>, status: u16, text: &str, confirm: bool) -> Result<Response> {
    let esc = text.replace('&', "&amp;").replace('<', "&lt;");
    let button = if confirm {
        "<form method=post><button style=\"font:inherit;font-weight:600;background:#9cc253;color:#0f2a1d;border:0;\
         border-radius:999px;padding:.6rem 1.4rem;cursor:pointer\">Unsubscribe</button></form>"
    } else {
        ""
    };
    let body = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><title>Graftyard</title>\
         <body style=\"margin:0;background:#0f2a1d;color:#f6f7f3;font:16px/1.5 Geist,system-ui,sans-serif\">\
         <main style=\"max-width:32rem;margin:15vh auto;padding:0 1.5rem\"><p style=\"color:#9cc253;font-weight:600\">\
         Graftyard</p><p>{esc}</p>{button}</main>"
    );
    crate::agents::respond(c, Reply::bytes(status, "text/html; charset=utf-8", body.into_bytes()))
}

// ---- reply by email ----

/// One routed reply (Email Routing's `email()` event). Every refusal is logged and the message is accepted and dropped,
/// not bounced: a bounce would tell a forger which tokens and addresses are real. Only a failure to commit is an
/// error, so Email Routing tries the message again.
pub async fn inbound(c: &Ctx<'_>, to: &str, raw: &[u8]) -> std::result::Result<(), String> {
    if !enabled(c) || !c.cfg.enabled.contains(&REPO_FORMAT_ISSUE_COMMENT) {
        console_log!("mail: a reply arrived before email is set up; dropped");
        return Ok(());
    }
    let key = reply_key(c.env).expect("enabled");
    let drop = |d: Drop| {
        console_log!("mail: reply dropped: {d:?}");
        Ok(())
    };
    let r = match Inbound::parse(to, raw, &key) {
        Ok(r) => r,
        Err(d) => return drop(d),
    };
    let account = r.token.account;
    let f = match crate::ui::identity_fold(c, account).await? {
        Some(f) => f,
        None => return drop(Drop::BadToken),
    };
    if let Err(d) = r.author(f.email().verified().map(Address::as_str)) {
        return drop(d);
    }
    let repo = crate::repo_by_id(c, r.token.thread.repo).await?;
    let Some((owner, name, repo, authz)) = crate::api::repo_named(c, repo).await else {
        return drop(Drop::BadToken);
    };
    // A session minted for this comment only: the leader reads the account's `Account` row and refuses a suspended or
    // signed-out account (`check_credential`).
    let who = Principal {
        actor: Actor::User(UserId(account)),
        scopes: ScopeSet(1),
        credential: Credential::Session(WebSessionId(Ulid::new(crate::now(), crate::rand10()))),
        sso_orgs: Default::default(),
    };
    let rd = match crate::api::read_repo(
        c,
        repo,
        &owner,
        &name,
        Some(&who),
        Some(authz),
        crate::api::Rows::All,
        crate::api::Gate::Readers,
    )
    .await
    {
        Ok(Ok(rd)) => rd,
        // A 5xx is the repository's leader not answering yet: fail so Email Routing delivers again.
        Ok(Err(x)) if x.status >= 500 => return Err(format!("the repository answered {}", x.status)),
        Ok(Err(x)) => {
            console_log!("mail: reply dropped: the repository answered {}", x.status);
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
    };
    let n = IssueNumber(r.token.thread.number);
    let op = IssueOp::Comment { on: CommentTarget::Issue(n), body: r.body.into(), reply_to: None };
    let what = graftyard_api::hosted::What::IssueCommentCreated { n: n.0 };
    let rid = request_of(r.message_id.as_deref(), &r.token);
    let reply = crate::api::commit_issue_as(c, &rd, &who, crate::api::to_wire(op), what, rid)
        .await
        .map_err(|e| e.to_string())?;
    match reply.status {
        201 => Ok(()),
        s if s >= 500 => Err(format!("the comment did not commit: {s}")),
        s => {
            console_log!("mail: reply refused {s}");
            Ok(())
        }
    }
}

/// A reply's request id: SHA-256 of its `Message-ID` and token under the tag `0x4d4c` ("ML"), so Email Routing's
/// redelivery commits once. A message with no `Message-ID` gets a fresh id.
fn request_of(message_id: Option<&str>, t: &ReplyToken) -> RequestId {
    use sha2::Digest as _;
    let Some(m) = message_id else { return RequestId(Ulid::new(crate::now(), crate::rand10())) };
    let h = sha2::Sha256::new()
        .chain_update(m)
        .chain_update(t.account.0.0.to_be_bytes())
        .chain_update(t.thread.rest_id().to_be_bytes())
        .finalize();
    let low = u128::from_be_bytes(h[..16].try_into().expect("16 bytes")) & ((1u128 << 112) - 1);
    RequestId(Ulid((0x4d4cu128 << 112) | low))
}

// ---- org invitations by email ----

/// `/orgs/{org}/invitations[/{id}]`: github.com's organization invitations, which the web's People page calls
/// (`web/src/areas/orgs/api.ts`, `ExtPaths`). GHES 3.22 has only `PUT /orgs/{org}/memberships/{username}`, which takes
/// no address, so these are Graftyard's own and no GHES path changes. `POST` takes `{email}` or `{invitee_id}`, with
/// `role` (`direct_member`, `admin`) and `team_ids`, commits `AuthzOp::Invite` on the org's `Authz` chain (format
/// 0x12.2, already enabled: `Invitee::Email` holds only the address's digest), and for an address mails the
/// `invitation` template after the commit. The invitation goes to whoever verifies that address: `PATCH
/// /user/memberships/orgs/{org}` accepts it (`Accept` reads the digest's `Names` claim, `ClaimEmail`). `GET` lists the
/// pending ones to an org admin; `DELETE` cancels one. Answers 404 before email is set up, as every route here does.
pub async fn org_invitations(c: &Ctx<'_>, req: &mut Request, org: &str, id: Option<&str>) -> Result<Reply> {
    const DOC: &str = "rest/orgs/members";
    if !enabled(c) {
        return Ok(Reply::not_found());
    }
    let (who, me) = match me(c, req).await? {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    let Some((o, AccountKind::Org)) = crate::ident::account_of(c, org).await.map_err(Error::RustError)? else {
        return Ok(Reply::not_found());
    };
    let Some(a) = crate::ident::authz_of(c, o).await.map_err(Error::RustError)? else {
        return Ok(Reply::not_found());
    };
    use graftyard_identity::AuthzRead as _;
    // GitHub answers a non-admin's list or invite as for an org it cannot see.
    if !a.is_admin(UserId(me)) {
        return Ok(Reply::not_found());
    }
    let commit = |op: Value| {
        commit_owner_as(c, ChainId::Authz(o), o, rid(), json!({ "cred": who.credential_shard(), "op": op }))
    };
    let method = req.method();
    match (method, id) {
        (Method::Get, None) => {
            let now = crate::now();
            let mut out = Vec::new();
            for (id, row) in a.org().invitations.iter().filter(|(_, r)| r.expires > now) {
                out.push(invitation_json(c, o, *id, row, None).await);
            }
            Ok(Reply::json(200, Value::Array(out)))
        }
        (Method::Delete, Some(id)) => {
            let Ok(id) = id.parse::<i64>() else { return Ok(Reply::not_found()) };
            let done = match commit(json!({ "Cancel": { "id": id } })).await {
                Ok(d) => d,
                Err(x) => return Ok(x),
            };
            Ok(match refused(&done).as_deref() {
                None => Reply::empty(204),
                Some("NoInvitation") => Reply::not_found(),
                Some(e) => unavailable(&format!("the cancel did not commit: {e}")),
            })
        }
        (Method::Post, None) => {
            let b: Value = req.json().await.unwrap_or(Value::Null);
            let invalid = |field: &'static str, code: &'static str| {
                let e = graftyard_wire::FieldError { resource: "OrganizationInvitation", field, code };
                Ok(Reply::json(422, graftyard_wire::validation_error("Validation Failed", DOC, &[e])))
            };
            let role = match b["role"].as_str().unwrap_or("direct_member") {
                "direct_member" => graftyard_identity::OrgRole::Member,
                "admin" => graftyard_identity::OrgRole::Admin,
                _ => return invalid("role", "invalid"),
            };
            let Some(teams) = b["team_ids"].as_array().map_or(Some(vec![]), |t| t.iter().map(Value::as_i64).collect())
            else {
                return invalid("team_ids", "invalid");
            };
            let now = crate::now();
            let (invitee, address) = if let Some(u) = b["invitee_id"].as_i64() {
                (graftyard_identity::Invitee::User(UserId(AccountId(graftyard_types::DbId(u)))), None)
            } else {
                let Some(addr) = Address::parse(b["email"].as_str().unwrap_or_default()) else {
                    return invalid("email", if b["email"].is_null() { "missing_field" } else { "invalid" });
                };
                let digest = graftyard_identity::email::email_digest(&addr);
                let pending = a
                    .org()
                    .invitations
                    .values()
                    .any(|r| r.expires > now && r.invitee == graftyard_identity::Invitee::Email(digest));
                if pending {
                    return invalid("email", "already_invited");
                }
                (graftyard_identity::Invitee::Email(digest), Some(addr))
            };
            let op = json!({ "Invite": { "invitee": invitee, "role": role, "teams": teams } });
            let done = match commit(op).await {
                Ok(d) => d,
                Err(x) => return Ok(x),
            };
            match refused(&done).as_deref() {
                None => {}
                Some("AlreadyMember") => return invalid("invitee_id", "already_member"),
                Some("NoTeam") => return invalid("team_ids", "invalid"),
                Some("Forbidden") => return Ok(Reply::not_found()),
                Some(e) => return Ok(unavailable(&format!("the invitation did not commit: {e}"))),
            }
            let Some(id) = done.pointer("/ok/out/Invitation").and_then(Value::as_i64) else {
                return Ok(unavailable(&format!("no invitation id: {done}")));
            };
            let row = graftyard_identity::InvitationRow {
                invitee,
                grant: graftyard_identity::InvitationGrant::Org {
                    role,
                    teams: teams.iter().map(|t| graftyard_identity::TeamId(graftyard_types::DbId(*t))).collect(),
                },
                inviter: Some(me),
                expires: Timestamp(now.0 + graftyard_identity::INVITATION_TTL.as_millis() as u64),
            };
            let id = graftyard_identity::InvitationId(graftyard_types::DbId(id));
            if let Some(addr) = &address {
                let inviter = crate::ident::login(c, me).await.unwrap_or_default();
                let link = format!("https://{}/orgs/{org}/invitation", c.cfg.host);
                let role = if role == graftyard_identity::OrgRole::Admin { "an owner" } else { "a member" };
                let days = format!("{} days", graftyard_identity::INVITATION_TTL.as_secs() / 86_400);
                let vars = [
                    ("org", org),
                    ("inviter", inviter.as_str()),
                    ("role", role),
                    ("email", addr.as_str()),
                    ("link", link.as_str()),
                    ("expires", days.as_str()),
                    ("host", c.cfg.host.as_str()),
                ];
                send_account(
                    c,
                    addr.as_str(),
                    mail::INVITATION,
                    &format!("{inviter} invited you to join {org}"),
                    &vars,
                );
            }
            Ok(Reply::json(201, invitation_json(c, o, id, &row, address.as_ref()).await))
        }
        _ => Ok(Reply::not_found()),
    }
}

/// github.com's `organization-invitation`. An address invitation names its address only in the reply to the `POST`
/// that made it: the fold keeps the digest, so a list shows `email: null` [inference: the People page then shows the
/// invitation by its id].
async fn invitation_json(
    c: &Ctx<'_>,
    o: AccountId,
    id: graftyard_identity::InvitationId,
    row: &graftyard_identity::InvitationRow,
    address: Option<&Address>,
) -> Value {
    let api = format!("https://{}/api/v3", c.cfg.host);
    let login = match row.invitee {
        graftyard_identity::Invitee::User(u) => Value::from(crate::ident::login(c, u.0).await),
        graftyard_identity::Invitee::Email(_) => Value::Null,
    };
    let (role, teams) = match &row.grant {
        graftyard_identity::InvitationGrant::Org { role: graftyard_identity::OrgRole::Admin, teams } => {
            ("admin", teams.len())
        }
        graftyard_identity::InvitationGrant::Org { teams, .. } => ("direct_member", teams.len()),
        graftyard_identity::InvitationGrant::Repo(_) => ("direct_member", 0),
    };
    let inviter = match row.inviter {
        Some(a) => {
            let l = crate::ident::login(c, a).await.unwrap_or_default();
            crate::ident::user_json(c, a, &l, false)
        }
        None => Value::Null,
    };
    let sent = row.expires.0.saturating_sub(graftyard_identity::INVITATION_TTL.as_millis() as u64);
    json!({
        "id": id.0.0, "node_id": graftyard_wire::ids::legacy("OrganizationInvitation", id.0.0),
        "login": login, "email": address.map(Address::as_str), "role": role,
        "created_at": graftyard_wire::time::iso(Timestamp(sent)), "failed_at": null, "failed_reason": null,
        "inviter": inviter, "team_count": teams,
        "invitation_teams_url": format!("{api}/organizations/{}/invitations/{}/teams", o.0.0, id.0.0),
        "invitation_source": "member",
    })
}
