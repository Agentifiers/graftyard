//! M7-WP10 (`build/BUILD-PLAN.md`; `design/SHARED.md`, "Identity and tokens"): the web app's sign-in second step, its
//! security settings, the OAuth consent and device-code pages' private API, an org's two-factor requirement, and the
//! read gate's two-factor check. Every route is under `/_t/ui/` (`crate::ui`), so no GHES path changes.
//!
//! - **Second step.** A password that checks on an account with a factor commits `StartAttempt` and answers the
//!   attempt's secret, never a session. `POST /login/two-factor` checks a TOTP code, a recovery code, or a WebAuthn
//!   assertion here, then commits `UseFactor`, whose leader refuses a replayed step, counter, or recovery code and starts
//!   the session in the same entry. A wrong factor commits `FailAttempt`; the fifth drops the attempt.
//! - **Settings.** Adding or removing a factor, new recovery codes, and a new password spend a current factor
//!   (`proof`), so a stolen session alone changes nothing. A WebAuthn challenge is derived from the session or the
//!   attempt (`challenge`), so the edge keeps no state between a ceremony's two requests.
//! - **Consent and device pages.** The person's session authorizes: `PutCode` and `ApproveCode` under
//!   `Credential::Session`. With no session the page signs in first (`/login?return_to=`).
//! - **The org requirement** (`SetTwoFactorRequired`, Authz 0x12.19): refused unless the admin turning it on has a
//!   factor; it writes `HoldForOrg` for each admin with one, then removes outside collaborators without one from the
//!   org's repositories with `IssueOp::RemoveCollaborator` under the admin's session (GHES).
//! - **The gate** (`barred`): a member or collaborator without a factor is refused the private repositories of an org
//!   that requires one, and of a fork of one, from the edge's read of their `Identity` fold, at most `READ_CACHE` old
//!   (`decisions/OPEN-QUESTIONS.md`, F220).
//! - **Notices** go through M7-WP9's `crate::mail::send_account`: a new browser's sign-in (`notify`) and a factor change
//!   (`notify_factor`).

use std::cell::RefCell;
use std::collections::BTreeMap;

use graftyard_identity::factors::{self, FactorKind, FactorRows, Spend};
use graftyard_identity::webauthn::{self, Expect, b64url, unb64url};
use graftyard_identity::{
    AccountKind, Actor, AuthzFold, AuthzRead, IDENTITY_FORMAT_V7, IdentityCmd, IdentityFold, IdentityOp, OrgRole,
    Principal, READ_CACHE, UserId, WebSessionId,
};
use graftyard_types::{AccountId, ChainId, CredentialShard, RepoId, Timestamp, Ulid};
use graftyard_wire::Reply;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use worker::*;

use crate::Ctx;
use crate::api::unavailable;
use crate::ident::{Client, client_of, code_shard, commit_owner, commit_system, refused};
use crate::ui::{DOC, identity_fold, session_cookie};

const OPERATOR: CredentialShard = CredentialShard::NONE;
/// A browser that has signed in here before carries this, so a sign-in from it sends no new-device notice.
const DEVICE_COOKIE: &str = "__Host-gy_device";

fn invalid(message: &str) -> Reply {
    Reply::json(422, json!({ "message": message, "documentation_url": DOC }))
}

fn secret_hex(n: usize) -> String {
    let mut s = String::new();
    while s.len() < n * 2 {
        for b in crate::rand10() {
            if s.len() < n * 2 {
                s.push_str(&format!("{b:02x}"));
            }
        }
    }
    s
}

fn sha(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// A WebAuthn challenge the edge can derive again: for a ceremony under a session, or for a sign-in's attempt.
fn challenge(kind: &str, of: &str) -> [u8; 32] {
    sha(&[b"graftyard/webauthn/", kind.as_bytes(), b"/", of.as_bytes()])
}

fn expect<'a>(c: &'a Ctx<'_>, challenge: &'a [u8], origin: &'a str) -> Expect<'a> {
    Expect { challenge, origin, rp_id: &c.cfg.host }
}

/// Commits an `IdentityOp` on `account`'s chain. `Err` is the reply to send; `Ok(Some(e))` is a refusal's variant.
async fn identity(
    c: &Ctx<'_>,
    account: AccountId,
    cred: CredentialShard,
    op: IdentityOp,
) -> std::result::Result<Option<String>, Reply> {
    crate::ident::enabled(c, IDENTITY_FORMAT_V7)?;
    let cmd = serde_json::to_value(IdentityCmd { cred, op }).map_err(|e| unavailable(&e.to_string()))?;
    let done = commit_owner(c, ChainId::Identity(account), account, cmd).await?;
    if done.get("ok").is_none() && done.get("refused").is_none() {
        return Err(unavailable(&format!("the second-factor write did not commit: {done}")));
    }
    Ok(refused(&done))
}

fn factor_refusal(e: &str) -> Reply {
    match e {
        "Replayed" | "NoFactor" | "NeedFactor" => invalid("Two-factor authentication failed."),
        "SoleAdmin" => invalid(
            "You are the only owner of an organization that requires two-factor authentication: add another owner first.",
        ),
        "BadFactor" => invalid("That factor cannot be added."),
        "Forbidden" | "Unauthorized" => Reply::error(401, "Requires authentication", DOC),
        e => unavailable(&format!("the second-factor write was refused: {e}")),
    }
}

// ---- the sign-in's second step ----

/// After a password checked: `None` when the account has no factor (the caller starts the session), else the
/// attempt's reply. A factor exists only from 0x14.7's own entries, so an install that never enabled it is unchanged.
pub(crate) async fn owed(
    c: &Ctx<'_>,
    account: AccountId,
    fold: Option<&IdentityFold>,
    login: &str,
) -> std::result::Result<Option<Reply>, Reply> {
    let Some(rows) = fold.map(IdentityFold::factors).filter(|r| r.enabled()) else { return Ok(None) };
    let attempt = secret_hex(20);
    let hash = sha(&[attempt.as_bytes()]);
    let op = IdentityOp::StartAttempt { hash, started: crate::now() };
    if let Some(e) = identity(c, account, OPERATOR, op).await? {
        return Err(unavailable(&format!("the sign-in attempt did not commit: {e}")));
    }
    let login = crate::ident::login(c, account).await.unwrap_or_else(|| login.to_owned());
    Ok(Some(Reply::json(
        200,
        json!({ "login": login, "two_factor": true, "attempt": attempt, "methods": methods(rows, &challenge("login", &attempt)) }),
    )))
}

/// What the second step offers, with a WebAuthn request's challenge and allowed credentials.
fn methods(rows: &FactorRows, ch: &[u8]) -> Value {
    let keys: Vec<String> = rows
        .factors
        .values()
        .filter_map(|r| match &r.kind {
            FactorKind::WebAuthn { credential, .. } => Some(b64url(credential)),
            _ => None,
        })
        .collect();
    json!({
        "totp": rows.totp().is_some(),
        "recovery": rows.recovery().is_some_and(|(_, r)| r.usable()),
        "webauthn": (!keys.is_empty()).then(|| json!({ "challenge": b64url(ch), "credentials": keys })),
    })
}

/// A WebAuthn assertion as the page sends it (`navigator.credentials.get`, base64url fields).
fn assertion(c: &Ctx<'_>, rows: &FactorRows, w: &Value, ch: &[u8]) -> Option<(u32, Spend)> {
    let b = |k: &str| w[k].as_str().and_then(unb64url);
    let (id, row) = rows.key(&b("credential")?)?;
    let FactorKind::WebAuthn { public, .. } = &row.kind else { return None };
    let origin = format!("https://{}", c.cfg.host);
    let counter = webauthn::assert(
        public,
        &b("authenticator_data")?,
        &b("client_data")?,
        &b("signature")?,
        &expect(c, ch, &origin),
    )
    .ok()?;
    let spend = Spend::Counter(counter);
    rows.refuse_spend(id, &spend).is_none().then_some((id, spend))
}

/// The factor a request body proves: `code` (TOTP or recovery) or `webauthn` against `ch`.
fn proof_of(c: &Ctx<'_>, rows: &FactorRows, body: &Value, ch: &[u8]) -> Option<(u32, Spend)> {
    if let Some(code) = body["code"].as_str() {
        return rows.spend_of_code(code, crate::now().0);
    }
    assertion(c, rows, &body["webauthn"], ch)
}

/// `POST /_t/ui/login/two-factor` with `{login, attempt}` and `code` or `webauthn`.
async fn two_factor(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let (Some(login), Some(attempt)) = (b["login"].as_str(), b["attempt"].as_str()) else {
        return Ok(invalid("login and attempt"));
    };
    let expired = || invalid("Your sign-in timed out. Start again.");
    let Some((account, AccountKind::User)) = crate::ident::account_of(c, login).await.map_err(Error::RustError)? else {
        return Ok(expired());
    };
    let fold = match identity_fold(c, account).await {
        Ok(Some(f)) => f,
        Ok(None) => return Ok(expired()),
        Err(e) => return Ok(unavailable(&e)),
    };
    let rows = fold.factors();
    let hash = sha(&[attempt.as_bytes()]);
    let now = crate::now();
    match rows.attempts.get(&hash) {
        Some((started, _)) if now.0.saturating_sub(started.0) <= factors::ATTEMPT_TTL_MS => {}
        _ => return Ok(expired()),
    }
    let Some((id, spend)) = proof_of(c, rows, &b, &challenge("login", attempt)) else {
        if let Err(x) = identity(c, account, OPERATOR, IdentityOp::FailAttempt { hash }).await {
            return Ok(x);
        }
        return Ok(invalid("Two-factor authentication failed."));
    };
    let session = WebSessionId(Ulid::new(now, crate::rand10()));
    let op =
        IdentityOp::UseFactor { attempt: hash, id, spend, session, install: graftyard_identity::install_account() };
    match identity(c, account, OPERATOR, op).await {
        Err(x) => Ok(x),
        Ok(Some(e)) => Ok(match e.as_str() {
            "Suspended" => Reply::error(401, "Incorrect username or password.", DOC),
            "WrongMethod" => Reply::error(403, "This install does not sign in with a password.", DOC),
            e => factor_refusal(e),
        }),
        Ok(None) => {
            let login = crate::ident::login(c, account).await.unwrap_or_else(|| login.to_owned());
            let mut r =
                Reply::json(200, json!({ "login": login })).with("set-cookie", session_cookie(account, session));
            if let Some(set) = notify_sign_in(c, req, account, &fold, &login, kind_word(rows, id)) {
                r.headers.push(("set-cookie", set));
            }
            Ok(r)
        }
    }
}

fn kind_word(rows: &FactorRows, id: u32) -> &'static str {
    match rows.factors.get(&id).map(|r| &r.kind) {
        Some(FactorKind::Totp { .. }) => "an authenticator app",
        Some(FactorKind::WebAuthn { .. }) => "a security key",
        _ => "a recovery code",
    }
}

// ---- notices (M7-WP9's templates) ----

/// The sign-in notice for a browser that has not signed in here before: M7-WP9's `sign-in` template to the account's
/// first verified address, after the reply. Answers the device cookie to set, or `None` for a known browser.
pub(crate) fn notify_sign_in(
    c: &Ctx<'_>,
    req: &Request,
    account: AccountId,
    fold: &IdentityFold,
    login: &str,
    factor: &str,
) -> Option<String> {
    let cookies = req.headers().get("cookie").ok().flatten().unwrap_or_default();
    if cookies.split(';').any(|kv| kv.trim().starts_with(&format!("{DEVICE_COOKIE}="))) {
        return None;
    }
    let _ = account;
    if crate::mail::enabled(c)
        && let Some(to) = fold.email().verified().next()
    {
        let ua = req.headers().get("user-agent").ok().flatten().unwrap_or_default();
        let place = req.cf().and_then(|cf| cf.country()).unwrap_or_default();
        let where_ = format!("{} ({ua}), with {factor}", if place.is_empty() { "an unknown place" } else { &place });
        let when = graftyard_wire::iso(crate::now());
        let vars =
            [("login", login), ("when", when.as_str()), ("where", where_.as_str()), ("host", c.cfg.host.as_str())];
        crate::mail::send_account(
            c,
            to.as_str(),
            graftyard_git::email::SIGN_IN,
            &format!("A new sign-in to {login}"),
            &vars,
        );
    }
    Some(format!("{DEVICE_COOKIE}={}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=31536000", secret_hex(16)))
}

/// The second-factor change notice (M7-WP9's `factor` template) to the account's first verified address, after the
/// change committed; GitHub mails every 2FA change, so a stolen session cannot change a factor unseen.
async fn notify_factor(c: &Ctx<'_>, account: AccountId, fold: &IdentityFold, factor: &str, action: &str) {
    if !crate::mail::enabled(c) {
        return;
    }
    let Some(to) = fold.email().verified().next() else { return };
    let login = crate::ident::login(c, account).await.unwrap_or_default();
    let when = graftyard_wire::iso(crate::now());
    let vars = [
        ("login", login.as_str()),
        ("factor", factor),
        ("action", action),
        ("when", when.as_str()),
        ("host", c.cfg.host.as_str()),
    ];
    crate::mail::send_account(
        c,
        to.as_str(),
        graftyard_git::email::FACTOR,
        "Two-factor authentication changed on your account",
        &vars,
    );
}

// ---- settings ----

fn security_json(fold: &IdentityFold, session: Option<&WebSessionId>) -> Value {
    let rows = fold.factors();
    let at = |t: Timestamp| graftyard_wire::iso(t);
    let keys: Vec<Value> = rows
        .factors
        .iter()
        .filter_map(|(id, r)| match &r.kind {
            FactorKind::WebAuthn { name, .. } => Some(json!({ "id": id, "name": name, "added_at": at(r.added) })),
            _ => None,
        })
        .collect();
    let first = rows.factors.values().filter(|r| !matches!(r.kind, FactorKind::Recovery { .. })).map(|r| r.added).min();
    let (recovery_at, recovery_left) = match rows.recovery() {
        Some((_, r)) => {
            let FactorKind::Recovery { codes } = &r.kind else { unreachable!() };
            (Some(at(r.added)), codes.iter().filter(|c| !r.spent.contains(*c)).count())
        }
        None => (None, 0),
    };
    let sudo = session.map(|s| b64url(&sudo_at(s, 0)));
    json!({
        "two_factor": {
            "enabled": rows.enabled(),
            "method": if rows.totp().is_some() { Some("app") } else if keys.is_empty() { None } else { Some("security_key") },
            "enabled_at": first.map(at),
            "recovery_codes_generated_at": recovery_at,
            "recovery_codes_left": recovery_left,
            "totp": rows.totp().is_some(),
            "keys": keys,
            "methods": methods(rows, &sudo.as_deref().and_then(unb64url).unwrap_or_default()),
        },
        "password_changed_at": null,
    })
}

fn new_recovery() -> (Vec<String>, Box<[[u8; 32]]>) {
    let mut texts = Vec::new();
    while texts.len() < factors::RECOVERY_CODES {
        let r = crate::rand10();
        texts.push(factors::recovery_text(r[..5].try_into().expect("5")));
        texts.push(factors::recovery_text(r[5..].try_into().expect("5")));
    }
    let hashes = texts.iter().map(|t| factors::recovery_hash(t)).collect();
    (texts, hashes)
}

/// The signed-in user, their `Identity` fold, and their session (for its WebAuthn challenge).
async fn me(c: &Ctx<'_>, req: &Request) -> Result<std::result::Result<(Principal, AccountId, IdentityFold), Reply>> {
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Err(Reply::error(401, "Requires authentication", DOC)));
    };
    // A web session only: a token never changes factors, and the WebAuthn challenges derive from the session.
    let (Actor::User(u), Some(_)) = (who.actor, session_of(&who)) else {
        return Ok(Err(Reply::error(403, "Second factors change only from a signed-in browser", DOC)));
    };
    Ok(match identity_fold(c, u.0).await {
        Ok(Some(f)) => Ok((who, u.0, f)),
        Ok(None) => Err(Reply::not_found()),
        Err(e) => Err(unavailable(&e)),
    })
}

/// `GET /settings/sessions`: the web sessions `SignIn` and `UseFactor` started and no `SignOut` ended, less those the
/// account's `sessions_not_before` or the cookie's lifetime already ended. The fold keeps no device, address, or
/// last use, so a row names its sign-in method and start. `DELETE /settings/sessions/{id}` commits `SignOut` for
/// another of the caller's sessions (422 for the one in use, as signing out is the way to end that).
async fn sessions(c: &Ctx<'_>, req: &Request, revoke: Option<&str>) -> Result<Reply> {
    let (who, me, fold) = match me(c, req).await? {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    let current = session_of(&who);
    if let Some(id) = revoke {
        let Some(id) = id.parse::<Ulid>().ok().map(WebSessionId).filter(|s| fold.sessions.contains_key(s)) else {
            return Ok(invalid("That session has already ended."));
        };
        if Some(id) == current {
            return Ok(invalid("You cannot revoke the session you are using. Sign out instead."));
        }
        // `SignOut` is the base format's, so this commits without `identity`'s 0x14.7 check.
        let cmd = serde_json::to_value(IdentityCmd { cred: who.credential_shard(), op: IdentityOp::SignOut { id } })?;
        return Ok(match commit_owner(c, ChainId::Identity(me), me, cmd).await {
            Err(x) => x,
            Ok(d) => match refused(&d) {
                None if d.get("ok").is_some() => Reply::empty(204),
                e => unavailable(&format!("the sign-out did not commit: {e:?} {d}")),
            },
        });
    }
    let row =
        crate::system_read(c, ChainId::Names(graftyard_identity::account_shard(me)), json!({ "account": me.0.0 }))
            .await
            .map_err(Error::RustError)?;
    let row: Option<graftyard_identity::AccountRow> = serde_json::from_value(row["account"].clone()).unwrap_or(None);
    let floor = row.map_or(0, |r| r.sessions_not_before.0).max(crate::now().0.saturating_sub(crate::ui::SESSION_MS));
    let list: Vec<Value> = fold
        .sessions
        .iter()
        .rev()
        .filter(|(id, _)| id.0.time().0 >= floor)
        .map(|(id, method)| {
            let how = match method {
                graftyard_identity::SignInMethod::Password => "Browser, password sign-in",
                graftyard_identity::SignInMethod::Saml => "Browser, SAML sign-in",
                graftyard_identity::SignInMethod::Oidc => "Browser, OpenID Connect sign-in",
                graftyard_identity::SignInMethod::Ldap => "Browser, LDAP sign-in",
                graftyard_identity::SignInMethod::Link => "Browser, bootstrap link sign-in",
            };
            let at = graftyard_wire::iso(id.0.time());
            json!({ "id": id.0.to_string(), "kind": "web", "device": how, "signed_in_at": at, "current": Some(*id) == current })
        })
        .collect();
    Ok(Reply::json(200, Value::Array(list)))
}

fn session_of(who: &Principal) -> Option<WebSessionId> {
    match who.credential {
        graftyard_identity::Credential::Session(s) => Some(s),
        _ => None,
    }
}

/// How long a step-up WebAuthn challenge serves: one per session per bucket, so a key that keeps no signature counter
/// (WebAuthn allows 0 every time) cannot replay an old assertion past the next bucket [guess: GitHub's sudo mode lasts
/// longer, but asks again for each factor change].
const SUDO_BUCKET_MS: u64 = 5 * 60_000;

/// The step-up challenge for `session` in the bucket `back` buckets ago (0: now).
fn sudo_at(session: &WebSessionId, back: u64) -> [u8; 32] {
    let bucket = (crate::now().0 / SUDO_BUCKET_MS).saturating_sub(back);
    challenge("sudo", &format!("{}/{bucket}", session.0))
}

/// `proof` for a change to an account with a factor, or `None` for one without: `Err` when it is owed and missing.
fn proof(
    c: &Ctx<'_>,
    who: &Principal,
    rows: &FactorRows,
    b: &Value,
) -> std::result::Result<Option<(u32, Spend)>, Reply> {
    if !rows.enabled() {
        return Ok(None);
    }
    let session = session_of(who).expect("settings run under a session (`me`)");
    match proof_of(c, rows, &b["proof"], &sudo_at(&session, 0))
        .or_else(|| proof_of(c, rows, &b["proof"], &sudo_at(&session, 1)))
    {
        Some(p) => Ok(Some(p)),
        None => Err(invalid("Confirm with your authenticator app, a security key, or a recovery code.")),
    }
}

/// `PUT /_t/ui/settings/password`'s factor: `Confirm` spends it first when the account has one.
pub(crate) async fn confirm(
    c: &Ctx<'_>,
    who: &Principal,
    me: AccountId,
    code: Option<&str>,
) -> std::result::Result<(), Reply> {
    let fold = match identity_fold(c, me).await {
        Ok(f) => f,
        Err(e) => return Err(unavailable(&e)),
    };
    let Some(rows) = fold.as_ref().map(IdentityFold::factors).filter(|r| r.enabled()) else { return Ok(()) };
    let Some(proof) = code.and_then(|code| rows.spend_of_code(code, crate::now().0)) else {
        return Err(invalid("Confirm with a code from your authenticator app or a recovery code."));
    };
    match identity(c, me, who.credential_shard(), IdentityOp::Confirm { proof }).await? {
        None => Ok(()),
        Some(e) => Err(factor_refusal(&e)),
    }
}

async fn settings(c: &Ctx<'_>, req: &mut Request, method: &Method, rest: &[&str]) -> Result<Reply> {
    let (who, me, fold) = match me(c, req).await? {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    let rows = fold.factors().clone();
    let b: Value = if *method == Method::Get { Value::Null } else { req.json().await.unwrap_or(Value::Null) };
    let add = |kind, recovery, proof| IdentityOp::AddFactor { kind, recovery, proof };
    let (op, codes) = match (method, rest) {
        (Method::Get, []) => return Ok(Reply::json(200, security_json(&fold, session_of(&who).as_ref()))),
        // A new TOTP seed, which the browser holds until it sends it back with a code from it.
        (Method::Post, ["two-factor", "setup"]) => {
            let mut seed = Vec::new();
            seed.extend_from_slice(&crate::rand10());
            seed.extend_from_slice(&crate::rand10());
            let secret = factors::base32(&seed);
            let login = crate::ident::login(c, me).await.unwrap_or_default();
            let uri = format!("otpauth://totp/Graftyard:{login}?secret={secret}&issuer=Graftyard");
            return Ok(Reply::json(200, json!({ "secret": secret, "otpauth_uri": uri })));
        }
        (Method::Post, ["two-factor"]) => {
            let Some(seed) = b["secret"].as_str().and_then(factors::unbase32).filter(|s| s.len() == 20) else {
                return Ok(invalid("Start setup again."));
            };
            if factors::totp_step(&seed, b["code"].as_str().unwrap_or(""), crate::now().0, 0).is_none() {
                return Ok(invalid("Two-factor code verification failed. Please try again."));
            }
            let proof = match proof(c, &who, &rows, &b) {
                Ok(p) => p,
                Err(r) => return Ok(r),
            };
            let (texts, hashes) = new_recovery();
            let first = !rows.enabled();
            let kind = FactorKind::Totp { seed: seed.into_boxed_slice().into() };
            (add(kind, first.then_some(hashes), proof), first.then_some(texts))
        }
        (Method::Post, ["webauthn", "options"]) => {
            let login = crate::ident::login(c, me).await.unwrap_or_default();
            let exclude: Vec<String> = rows
                .factors
                .values()
                .filter_map(|r| match &r.kind {
                    FactorKind::WebAuthn { credential, .. } => Some(b64url(credential)),
                    _ => None,
                })
                .collect();
            let ch = session_of(&who).map(|s| challenge("register", &s.0.to_string())).unwrap_or_default();
            return Ok(Reply::json(
                200,
                json!({ "challenge": b64url(&ch), "rp": { "id": c.cfg.host, "name": "Graftyard" },
                    "user": { "id": b64url(&me.0.0.to_be_bytes()), "name": login }, "exclude": exclude }),
            ));
        }
        (Method::Post, ["webauthn"]) => {
            let ch = session_of(&who).map(|s| challenge("register", &s.0.to_string())).unwrap_or_default();
            let field = |k: &str| b[k].as_str().and_then(unb64url);
            let origin = format!("https://{}", c.cfg.host);
            let reg = match (field("attestation_object"), field("client_data")) {
                (Some(a), Some(d)) => webauthn::register(&a, &d, &expect(c, &ch, &origin)),
                _ => Err("attestation_object and client_data"),
            };
            let reg = match reg {
                Ok(r) => r,
                Err(why) => return Ok(invalid(&format!("The security key was not registered: {why}."))),
            };
            let proof = match proof(c, &who, &rows, &b) {
                Ok(p) => p,
                Err(r) => return Ok(r),
            };
            let name: String = b["name"].as_str().unwrap_or("Security key").trim().chars().take(64).collect();
            let (texts, hashes) = new_recovery();
            let first = !rows.enabled();
            let kind = FactorKind::WebAuthn {
                credential: reg.credential.into(),
                public: reg.public.into(),
                name: if name.is_empty() { "Security key".into() } else { name.into() },
            };
            (add(kind, first.then_some(hashes), proof), first.then_some(texts))
        }
        (Method::Post, ["recovery-codes"]) => {
            let proof = match proof(c, &who, &rows, &b) {
                Ok(p) => p,
                Err(r) => return Ok(r),
            };
            let (texts, hashes) = new_recovery();
            (add(FactorKind::Recovery { codes: hashes }, None, proof), Some(texts))
        }
        // The authenticator app: the TOTP seed. A key: `keys/{id}`.
        (Method::Delete, ["two-factor"] | ["keys", _]) => {
            let id = match rest {
                ["keys", id] => id.parse().ok(),
                _ => rows.totp().map(|(id, _)| id),
            };
            let Some(id) = id.filter(|id| rows.factors.contains_key(id)) else { return Ok(Reply::not_found()) };
            let proof = match proof(c, &who, &rows, &b) {
                Ok(p) => p,
                Err(r) => return Ok(r),
            };
            (IdentityOp::RemoveFactor { id, proof }, None)
        }
        _ => return Ok(Reply::not_found()),
    };
    // M7-WP9's `factor` notice: what changed, as "{factor} {action}" reads ("a security key 'YubiKey 5C' added").
    let change = |kind: &FactorKind, action: &'static str| -> (String, &'static str) {
        let factor = match kind {
            FactorKind::Totp { .. } => "an authenticator app".to_owned(),
            FactorKind::WebAuthn { name, .. } => format!("a security key '{name}'"),
            FactorKind::Recovery { .. } => "new recovery codes".to_owned(),
        };
        (factor, action)
    };
    let notice = match &op {
        IdentityOp::AddFactor { kind: k @ FactorKind::Recovery { .. }, .. } => change(k, "generated"),
        IdentityOp::AddFactor { kind, .. } => change(kind, "added"),
        // The route answered 404 above for an id the rows do not hold.
        IdentityOp::RemoveFactor { id, .. } => change(&rows.factors[id].kind, "removed"),
        _ => unreachable!("settings commits only factor changes"),
    };
    match identity(c, me, who.credential_shard(), op).await {
        Err(x) => Ok(x),
        Ok(Some(e)) => Ok(factor_refusal(&e)),
        Ok(None) => {
            notify_factor(c, me, &fold, &notice.0, notice.1).await;
            let fold = identity_fold(c, me).await.ok().flatten().unwrap_or(fold);
            Ok(Reply::json(
                200,
                json!({ "security": security_json(&fold, session_of(&who).as_ref()), "recovery_codes": codes }),
            ))
        }
    }
}

// ---- OAuth: the consent page and the device page ----

/// A first-party client's name and GHES-era callbacks (`design/SHARED.md`, "Identity and tokens", OAuth).
fn first_party(id: &str) -> (&'static str, Vec<graftyard_identity::Url>) {
    use graftyard_wire::FirstPartyClient as F;
    let lo = || {
        vec![graftyard_identity::Url("http://localhost/".into()), graftyard_identity::Url("http://127.0.0.1/".into())]
    };
    match F::by_client_id(id) {
        Some(F::GhCli) => ("GitHub CLI", lo()),
        Some(F::Gcm) => ("Git Credential Manager", lo()),
        Some(F::VsCode) => ("Visual Studio Code", lo()),
        Some(F::DesktopProd | F::DesktopDev) => {
            ("GitHub Desktop", vec![graftyard_identity::Url("x-github-desktop-auth://oauth".into())])
        }
        None => ("", Vec::new()),
    }
}

/// The consent a request asks for, or its refusal (404 unknown client, 422 redirect mismatch).
async fn consent(
    c: &Ctx<'_>,
    q: &BTreeMap<String, String>,
) -> Result<std::result::Result<(Value, graftyard_identity::ClientId, String), Reply>> {
    let id = q.get("client_id").cloned().unwrap_or_default();
    let Some((client, k)) = client_of(c, &id).await.map_err(Error::RustError)? else {
        return Ok(Err(Reply::json(
            404,
            json!({ "message": "This application is not registered, or its client_id is wrong." }),
        )));
    };
    let (name, owner, callbacks, permissions, kind) = match k {
        Client::FirstParty => {
            let (n, cb) = first_party(&id);
            (n.to_owned(), "GitHub".to_owned(), cb, None, "oauth_app")
        }
        Client::Registered { name, owner, callbacks, permissions, app, .. } => {
            let login = crate::ident::login(c, owner).await.unwrap_or_default();
            (name, login, callbacks, permissions, if app.is_some() { "github_app" } else { "oauth_app" })
        }
    };
    let redirect =
        q.get("redirect_uri").filter(|r| !r.is_empty()).cloned().or_else(|| callbacks.first().map(|u| u.0.to_string()));
    let Some(redirect) = redirect.filter(|r| graftyard_identity::redirect_allowed(&callbacks, r)) else {
        return Ok(Err(invalid("The redirect_uri is not associated with this application.")));
    };
    let host = url::Url::parse(&redirect)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_owned(),
            })
        })
        .unwrap_or_default();
    let scopes: Vec<&str> =
        q.get("scope").map(|s| s.split([' ', ',']).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    let v = json!({
        "app": { "name": name, "owner": owner, "client_id": id, "homepage_url": "", "kind": kind },
        "scopes": if kind == "github_app" { vec![] } else { scopes },
        "permissions": permissions.as_ref().map(crate::ident::permissions_json),
        "redirect_uri": redirect,
        "redirect_host": host,
        "localhost": host.starts_with("localhost") || host.starts_with("127.0.0.1"),
        "already_authorized": false,
        "code_expires_in": graftyard_identity::AUTHORIZATION_CODE_TTL.as_secs(),
    });
    Ok(Ok((v, client, redirect)))
}

async fn authorize(c: &Ctx<'_>, req: &mut Request, method: &Method) -> Result<Reply> {
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", DOC));
    };
    // A web session only: a token, even a narrow fine-grained one, never mints another credential here.
    let (Actor::User(me), Some(_)) = (who.actor, session_of(&who)) else {
        return Ok(Reply::error(403, "Only a user authorizes an app from a signed-in browser", DOC));
    };
    let q: BTreeMap<String, String> = if *method == Method::Get {
        req.url()?.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect()
    } else {
        let b: Value = req.json().await.unwrap_or(Value::Null);
        b.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()
    };
    let (v, client, redirect) = match consent(c, &q).await? {
        Ok(x) => x,
        Err(r) => return Ok(r),
    };
    if *method == Method::Get {
        return Ok(Reply::json(200, v));
    }
    let Ok(mut to) = url::Url::parse(&redirect) else { return Ok(invalid("The redirect_uri is not a URL.")) };
    if q.get("decision").map(String::as_str) != Some("authorize") {
        to.query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("error_description", "The user has denied your application access.");
        if let Some(s) = q.get("state") {
            to.query_pairs_mut().append_pair("state", s);
        }
        return Ok(Reply::json(200, json!({ "redirect_to": to.to_string(), "expires_at": null })));
    }
    if let Err(x) = crate::ident::enabled(c, graftyard_identity::TOKENS_FORMAT_V2) {
        return Ok(x);
    }
    let code = secret_hex(20);
    let hash = graftyard_identity::code_hash(code.as_bytes());
    let cmd = json!({ "cred": who.credential_shard(), "op": { "PutCode": { "hash": hash,
        "kind": { "Authorization": { "redirect": redirect, "pkce": null } }, "client": client,
        "scopes": crate::ident::scopes_of(c, q.get("scope")).0, "account": me.0 } } });
    let done = match commit_system(c, code_shard(code.as_bytes()), cmd).await {
        Ok(d) => d,
        Err(x) => return Ok(x),
    };
    if let Some(e) = refused(&done) {
        return Ok(invalid(&format!("The authorization was refused: {e}")));
    }
    to.query_pairs_mut().append_pair("code", &code);
    if let Some(s) = q.get("state") {
        to.query_pairs_mut().append_pair("state", s);
    }
    let expires = Timestamp(crate::now().0 + graftyard_identity::AUTHORIZATION_CODE_TTL.as_millis() as u64);
    Ok(Reply::json(200, json!({ "redirect_to": to.to_string(), "expires_at": graftyard_wire::iso(expires) })))
}

/// A user code as the person typed it: upper case, `XXXX-XXXX`.
fn user_code(s: &str) -> String {
    let raw: String = s.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    if raw.len() == 8 { format!("{}-{}", &raw[..4], &raw[4..]) } else { raw }
}

async fn device(c: &Ctx<'_>, req: &mut Request, rest: &[&str]) -> Result<Reply> {
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", DOC));
    };
    // A web session only: a token, even a narrow fine-grained one, never mints another credential here.
    let (Actor::User(me), Some(_)) = (who.actor, session_of(&who)) else {
        return Ok(Reply::error(403, "Only a user authorizes a device from a signed-in browser", DOC));
    };
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let code = user_code(b["user_code"].as_str().unwrap_or(""));
    let hash = graftyard_identity::code_hash(code.as_bytes());
    let chain = code_shard(code.as_bytes());
    let v = crate::system_read(c, chain, json!({ "code": graftyard_lookup::hex(&hash) }))
        .await
        .map_err(Error::RustError)?;
    let row: Option<graftyard_identity::CodeRow> = serde_json::from_value(v["code"].clone())?;
    let now = crate::now();
    let row = match row {
        Some(r) if matches!(r.kind, graftyard_identity::CodeKind::User { .. }) => r,
        _ => return Ok(invalid("The code you entered is not valid. Check it and try again.")),
    };
    if row.expires <= now {
        return Ok(invalid("That code has expired. Start again on your device."));
    }
    if row.used || row.approved.is_some() {
        return Ok(invalid("That code was already used. Start again on your device."));
    }
    let client = row.client.map(|c| c.as_str().to_owned()).unwrap_or_default();
    let (name, owner) = match client_of(c, &client).await.map_err(Error::RustError)? {
        Some((_, Client::Registered { name, owner, .. })) => {
            (name, crate::ident::login(c, owner).await.unwrap_or_default())
        }
        _ => (first_party(&client).0.to_owned(), "GitHub".to_owned()),
    };
    let created = Timestamp(row.expires.0.saturating_sub(graftyard_identity::DEVICE_CODE_TTL.as_millis() as u64));
    let request = json!({ "user_code": code, "app": { "name": name, "owner": owner, "client_id": client },
        "scopes": row.scopes.names(), "created_at": graftyard_wire::iso(created), "expires_at": graftyard_wire::iso(row.expires) });
    match rest {
        [] => Ok(Reply::json(200, request)),
        ["authorize"] if b["decision"].as_str() == Some("authorize") => {
            let cmd =
                json!({ "cred": who.credential_shard(), "op": { "ApproveCode": { "user": hash, "account": me.0 } } });
            let done = match commit_system(c, chain, cmd).await {
                Ok(d) => d,
                Err(x) => return Ok(x),
            };
            Ok(match refused(&done) {
                None => Reply::json(200, json!({ "status": "authorized" })),
                Some(_) => invalid("That code was already used. Start again on your device."),
            })
        }
        // A denial commits nothing: the device keeps polling until its code lapses (F219).
        ["authorize"] => Ok(Reply::json(200, json!({ "status": "denied" }))),
        _ => Ok(Reply::not_found()),
    }
}

// ---- the org's requirement ----

/// The org's admins and the outside collaborators to remove, after `SetTwoFactorRequired { on: true }`.
async fn org_two_factor(c: &Ctx<'_>, req: &mut Request, method: &Method, org: &str) -> Result<Reply> {
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", DOC));
    };
    let Actor::User(me) = who.actor else { return Ok(Reply::error(403, "Only an owner sets this", DOC)) };
    let Some((o, AccountKind::Org)) = crate::ident::account_of(c, org).await.map_err(Error::RustError)? else {
        return Ok(Reply::not_found());
    };
    let Some(record) = crate::placement(c, o).await.map_err(Error::RustError)? else { return Ok(Reply::not_found()) };
    let Some(a) = crate::authz_read(c, o, &record).await.map_err(Error::RustError)? else {
        return Ok(Reply::not_found());
    };
    if !a.is_admin(me) {
        return Ok(Reply::error(403, "You must be an owner to change this.", DOC));
    }
    let mine = identity_fold(c, me.0).await.ok().flatten().is_some_and(|f| f.factors().enabled());
    let members: Vec<(UserId, OrgRole)> = a.members.iter().map(|(u, r)| (*u, *r)).collect();
    if *method == Method::Get {
        let mut without = Vec::new();
        for (u, _) in members.iter().take(100) {
            if !has_factor(c, u.0).await.unwrap_or(true)
                && let Some(l) = crate::ident::login(c, u.0).await
            {
                without.push(l);
            }
        }
        return Ok(Reply::json(
            200,
            json!({ "required": a.policy().two_factor_required, "viewer_has_two_factor": mine, "members_without": without }),
        ));
    }
    let b: Value = req.json().await.unwrap_or(Value::Null);
    let Some(on) = b["required"].as_bool() else { return Ok(invalid("required: true or false")) };
    if let Err(x) = crate::ident::enabled(c, graftyard_identity::AUTHZ_FORMAT_V19) {
        return Ok(x);
    }
    // GHES: only an owner with two-factor authentication turns the requirement on.
    if on && !mine {
        return Ok(invalid("Enable two-factor authentication on your own account first."));
    }
    // Holds first, so an owner cannot drop the last factor in the gap; releases after.
    let admins: Vec<UserId> = members.iter().filter(|(_, r)| *r == OrgRole::Admin).map(|(u, _)| *u).collect();
    if on {
        for u in &admins {
            if has_factor(c, u.0).await.unwrap_or(false)
                && let Err(x) = identity(c, u.0, OPERATOR, IdentityOp::HoldForOrg { org: o, on: true }).await
            {
                return Ok(x);
            }
        }
    }
    let cmd = graftyard_identity::AuthzCmd {
        cred: who.credential_shard(),
        op: graftyard_identity::AuthzOp::SetTwoFactorRequired { on },
    };
    let done = match commit_owner(c, ChainId::Authz(o), o, serde_json::to_value(&cmd)?).await {
        Ok(d) => d,
        Err(x) => return Ok(x),
    };
    if let Some(e) = refused(&done) {
        return Ok(if e == "Forbidden" {
            Reply::error(403, "You must be an owner to change this.", DOC)
        } else {
            unavailable(&e)
        });
    }
    let mut removed = Vec::new();
    if on {
        removed = remove_collaborators(c, &who, &a).await?;
    } else {
        for u in &admins {
            let _ = identity(c, u.0, OPERATOR, IdentityOp::HoldForOrg { org: o, on: false }).await;
        }
    }
    Ok(Reply::json(200, json!({ "required": on, "viewer_has_two_factor": mine, "removed_collaborators": removed })))
}

/// The org's repositories read at most this many when the requirement turns on [guess: one request's subrequests].
const REMOVE_REPOS_MAX: usize = 50;

/// GHES removes outside collaborators without two-factor authentication when an org starts requiring it.
async fn remove_collaborators(c: &Ctx<'_>, who: &Principal, a: &AuthzFold) -> Result<Vec<Value>> {
    let org = crate::ident::login(c, a.owner.unwrap_or(AccountId(graftyard_types::DbId(0)))).await.unwrap_or_default();
    let mut out = Vec::new();
    let names: Vec<String> = a
        .names
        .iter()
        .filter(|(_, e)| matches!(e, graftyard_identity::RepoEntry::Live { .. }))
        .map(|(k, _)| k.as_str().to_owned())
        .take(REMOVE_REPOS_MAX)
        .collect();
    for name in names {
        let Ok(Ok(rd)) = crate::api::read_core(c, &org, &name, Some(who)).await else { continue };
        for u in crate::collab::collaborators(&rd) {
            if has_factor(c, u).await.unwrap_or(true) {
                continue;
            }
            let op = graftyard_git::issue_ops::IssueOp::RemoveCollaborator { user: u };
            let rid = graftyard_types::RequestId(Ulid::new(crate::now(), crate::rand10()));
            let r = crate::api::commit_issue_as(c, &rd, who, op, graftyard_api::hosted::What::Deleted, rid).await?;
            let login = crate::ident::login(c, u).await.unwrap_or_default();
            out.push(json!({ "repository": name, "login": login, "status": r.status }));
        }
    }
    Ok(out)
}

// ---- the gate ----

thread_local! {
    /// Whether an account has a second factor, as its `Identity` fold said, by when that read started.
    static FACTORS: RefCell<BTreeMap<AccountId, (Timestamp, bool)>> = const { RefCell::new(BTreeMap::new()) };
}

/// Whether `account` has a second factor: from this isolate's read at most `READ_CACHE` old, else a fresh read.
pub(crate) async fn has_factor(c: &Ctx<'_>, account: AccountId) -> std::result::Result<bool, String> {
    let now = crate::now();
    let ttl = READ_CACHE.as_millis() as u64;
    if let Some(v) =
        FACTORS.with(|m| m.borrow().get(&account).filter(|(t, _)| now.0.saturating_sub(t.0) <= ttl).map(|(_, v)| *v))
    {
        return Ok(v);
    }
    let v = identity_fold(c, account).await?.is_some_and(|f| f.factors().enabled());
    FACTORS.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() >= 4_096 {
            m.clear();
        }
        m.insert(account, (now, v));
    });
    Ok(v)
}

/// Whether `a` is an org that requires two factors (Authz 0x12.19's `SetTwoFactorRequired`).
pub(crate) fn requires(a: &AuthzFold) -> bool {
    a.opened == Some(AccountKind::Org) && a.policy().two_factor_required
}

/// Whether the read gate bars `who` from a repository the gate already allowed, for want of a second factor: the
/// repository is not public (`public`: an anonymous caller is allowed too), its owner requires two factors
/// (`owner_requires`) or, for a fork (`root`, its network's root), the root's owner does, and the caller is a user
/// without one. GHES refuses such a member the org's resources and keeps the membership (F220); an App is not barred,
/// as GHES requires two factors of people. A fork owned by a collaborator's own account is covered through `root`.
pub(crate) async fn barred(
    c: &Ctx<'_>,
    who: Option<&Principal>,
    public: bool,
    owner_id: AccountId,
    owner_requires: bool,
    root: Option<RepoId>,
) -> std::result::Result<bool, String> {
    let Some(Actor::User(u)) = who.map(|p| p.actor) else { return Ok(false) };
    if public {
        return Ok(false);
    }
    let mut binds = owner_requires;
    if !binds && let Some(root) = root {
        let r = crate::repo_by_id(c, root).await?;
        if r.owner != owner_id {
            binds = crate::authz_read(c, r.owner, &r.record).await?.is_some_and(|a| requires(&a));
        }
    }
    if !binds {
        return Ok(false);
    }
    Ok(!has_factor(c, u.0).await?)
}

// ---- routing ----

/// One request under `/_t/ui/` this module owns.
pub(crate) async fn serve(c: &Ctx<'_>, req: &mut Request, method: &Method, segs: &[&str]) -> Result<Reply> {
    match (method, segs) {
        (Method::Post, ["login", "two-factor"]) => two_factor(c, req).await,
        (Method::Post, ["login", "device", rest @ ..]) => device(c, req, rest).await,
        (Method::Get | Method::Post, ["oauth", "authorize"]) => authorize(c, req, method).await,
        (_, ["settings", "security", rest @ ..]) => settings(c, req, method, rest).await,
        (Method::Get, ["settings", "sessions"]) | (Method::Delete, ["settings", "sessions", _]) => {
            sessions(c, req, segs.get(2).copied()).await
        }
        (Method::Get | Method::Put, ["orgs", org, "two-factor"]) => org_two_factor(c, req, method, org).await,
        _ => Ok(Reply::not_found()),
    }
}
