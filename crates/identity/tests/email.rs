//! M7-WP9's account email rows on real `Identity` members (format 0x14.5, `graftyard_identity::email`): a
//! verification link works once and only before it lapses, a reset link sets one password once, and every follower
//! applies the same rows, its `verify` comparing each code with the entry's time as the leader's `decide` did.

mod common;

use common::world::{FreshLeader, OPS, World};
use common::{A, B, C};
use graftyard_identity::email::{Address, CodeFor, Delivery, EmailCode, EmailOp, RESET_TTL_MS, Secret, VERIFY_TTL_MS};
use graftyard_identity::{
    AccountKind, IdentityCmd, IdentityErr, IdentityFold, IdentityOp, Login, NameKey, NamesOp, NamesOut, code_hash,
};
use graftyard_raft::CommitError;
use graftyard_types::{AccountId, CredentialShard, Timestamp};

fn own(a: AccountId) -> CredentialShard {
    CredentialShard { account: Some(a), key: None }
}

/// A signup as the edge makes it: the login claim assigns the account, then `edge::after_signup`, so the account's
/// own credential reads its `Account` row.
fn signup(w: &mut World, login: &str) -> AccountId {
    let login = Login::parse(login).unwrap();
    let claim = NamesOp::ClaimLogin { login: login.clone(), kind: AccountKind::User, account: None };
    let NamesOut::Account(a) = w.names_on(NameKey::Login(login.key()), claim).unwrap().out else { panic!() };
    for s in graftyard_identity::edge::after_signup(a, &login, AccountKind::User, Timestamp(1), &common::record()) {
        w.step(s);
    }
    a
}

fn email(w: &mut World, a: AccountId, cred: CredentialShard, op: EmailOp) -> Result<(), IdentityErr> {
    match w.identity_cmd(a, IdentityCmd { cred, op: IdentityOp::Email(op) }) {
        Ok(_) => Ok(()),
        Err(CommitError::Refused { err, .. }) => Err(err),
        Err(e) => panic!("{e:?}"),
    }
}

fn now(w: &mut World, a: AccountId) -> Timestamp {
    w.identity(a).now
}

fn followers(w: &mut World, a: AccountId) -> Vec<IdentityFold> {
    let g = w.identity(a);
    [A, B, C].iter().map(|s| g.m(*s).group_fold().fold.clone()).collect()
}

#[test]
fn a_verify_link_works_once_and_never_after_it_lapses() {
    let mut w = World::default();
    let a = signup(&mut w, "mara");
    let mara = Address::parse(" Mara@Mail.Example ").unwrap();
    assert_eq!(mara.as_str(), "mara@mail.example");
    email(&mut w, a, OPS, EmailOp::Add(mara.clone())).unwrap();
    let t = now(&mut w, a);
    let (code, late) = (code_hash(b"verify-1"), code_hash(b"verify-2"));
    let verify = |expires| EmailCode { code: CodeFor::Verify(mara.clone()), expires };
    email(&mut w, a, OPS, EmailOp::Issue { hash: code, code: verify(Timestamp(t.0 + VERIFY_TTL_MS)) }).unwrap();
    email(&mut w, a, OPS, EmailOp::Issue { hash: late, code: verify(Timestamp(t.0 + 60_000)) }).unwrap();
    // Only the operator issues and spends codes: the account cannot verify its own address without the link.
    assert_eq!(email(&mut w, a, own(a), EmailOp::Use { hash: code, password: None }), Err(IdentityErr::Forbidden));
    assert!(!w.identity(a).fresh_leader().email().is_verified(&mara));
    // The second code lapses: an entry after its `expires` refuses it.
    w.identity(a).advance(60_001);
    assert_eq!(email(&mut w, a, OPS, EmailOp::Use { hash: late, password: None }), Err(IdentityErr::NoCode));
    // The first works once.
    email(&mut w, a, OPS, EmailOp::Use { hash: code, password: None }).unwrap();
    assert_eq!(email(&mut w, a, OPS, EmailOp::Use { hash: code, password: None }), Err(IdentityErr::NoCode));
    let f = w.identity(a).fresh_leader();
    assert!(f.email().is_verified(&mara));
    assert_eq!(f.email().verified().collect::<Vec<_>>(), vec![&mara]);
    // A verified address takes no new verify code, and a reset code needs a password, not none.
    let again = EmailOp::Issue {
        hash: code_hash(b"verify-3"),
        code: verify(Timestamp(f.email().codes.len() as u64 + t.0 + VERIFY_TTL_MS)),
    };
    assert_eq!(email(&mut w, a, OPS, again), Err(IdentityErr::BadAddress));
    // Every member applied the same rows.
    let fs = followers(&mut w, a);
    assert!(fs.iter().all(|x| x.email() == fs[0].email()), "members disagree on the email rows");
}

#[test]
fn a_reset_link_sets_one_password_once_and_expires() {
    let mut w = World::default();
    let a = signup(&mut w, "mara");
    let t = now(&mut w, a);
    let reset = code_hash(b"reset-1");
    let code = EmailCode { code: CodeFor::Reset, expires: Timestamp(t.0 + RESET_TTL_MS) };
    email(&mut w, a, OPS, EmailOp::Issue { hash: reset, code: code.clone() }).unwrap();
    // Re-issuing the same code is a no-op; reusing its hash for another is refused.
    email(&mut w, a, OPS, EmailOp::Issue { hash: reset, code: code.clone() }).unwrap();
    let other = EmailCode { expires: Timestamp(t.0 + 5), ..code.clone() };
    assert_eq!(email(&mut w, a, OPS, EmailOp::Issue { hash: reset, code: other }), Err(IdentityErr::BadCode));
    assert_eq!(email(&mut w, a, OPS, EmailOp::Use { hash: reset, password: None }), Err(IdentityErr::BadCode));
    let first = Secret(Box::<str>::from("$argon2id$first"));
    email(&mut w, a, OPS, EmailOp::Use { hash: reset, password: Some(first.clone()) }).unwrap();
    assert_eq!(w.identity(a).fresh_leader().password, Some(first.clone()));
    let second = Secret(Box::<str>::from("$argon2id$second"));
    assert_eq!(email(&mut w, a, OPS, EmailOp::Use { hash: reset, password: Some(second) }), Err(IdentityErr::NoCode));
    assert_eq!(w.identity(a).fresh_leader().password, Some(first), "a spent link set a second password");
    // A code issued already lapsed is refused, and one past RESET_TTL_MS lapses.
    let t = now(&mut w, a);
    let dead = EmailCode { code: CodeFor::Reset, expires: t };
    assert_eq!(
        email(&mut w, a, OPS, EmailOp::Issue { hash: code_hash(b"reset-2"), code: dead }),
        Err(IdentityErr::BadCode)
    );
    let r3 = code_hash(b"reset-3");
    let live = EmailCode { code: CodeFor::Reset, expires: Timestamp(t.0 + RESET_TTL_MS) };
    email(&mut w, a, OPS, EmailOp::Issue { hash: r3, code: live }).unwrap();
    w.identity(a).advance(RESET_TTL_MS + 1);
    let p = Some(Secret(Box::<str>::from("$argon2id$late")));
    assert_eq!(email(&mut w, a, OPS, EmailOp::Use { hash: r3, password: p }), Err(IdentityErr::NoCode));
}

#[test]
fn delivery_and_addresses_are_the_account_s_own() {
    let mut w = World::default();
    let a = signup(&mut w, "mara");
    let b = signup(&mut w, "devon");
    assert_eq!(w.identity(a).fresh_leader().email().delivery, Delivery::Web, "web only until the account asks");
    assert_eq!(email(&mut w, a, own(b), EmailOp::SetDelivery(Delivery::Both)), Err(IdentityErr::Forbidden));
    assert_eq!(email(&mut w, a, OPS, EmailOp::SetDelivery(Delivery::Both)), Err(IdentityErr::Forbidden));
    email(&mut w, a, own(a), EmailOp::SetDelivery(Delivery::Both)).unwrap();
    assert!(w.identity(a).fresh_leader().email().delivery.email());
    // Removing an address drops its pending codes, so a link sent to it no longer verifies anything.
    let x = Address::parse("x@mail.example").unwrap();
    email(&mut w, a, own(a), EmailOp::Add(x.clone())).unwrap();
    let t = now(&mut w, a);
    let h = code_hash(b"verify-x");
    let code = EmailCode { code: CodeFor::Verify(x.clone()), expires: Timestamp(t.0 + VERIFY_TTL_MS) };
    email(&mut w, a, OPS, EmailOp::Issue { hash: h, code }).unwrap();
    email(&mut w, a, own(a), EmailOp::Remove(x.clone())).unwrap();
    assert_eq!(email(&mut w, a, OPS, EmailOp::Use { hash: h, password: None }), Err(IdentityErr::NoCode));
    // A one-click unsubscribe: only the edge, after it checked the signed link, turns the thread's subscription off,
    // and once off it commits nothing more.
    let t = graftyard_identity::ThreadId { repo: graftyard_types::RepoId(graftyard_types::DbId(9)), number: 4 };
    assert_eq!(email(&mut w, a, own(a), EmailOp::Unsubscribe(t)), Err(IdentityErr::Forbidden));
    email(&mut w, a, OPS, EmailOp::Unsubscribe(t)).unwrap();
    assert_eq!(w.identity(a).fresh_leader().user().subscriptions.get(&t).map(|(s, _)| *s), Some(false));
    let before = w.identity(a).fresh_leader().clone();
    email(&mut w, a, OPS, EmailOp::Unsubscribe(t)).unwrap();
    assert_eq!(w.identity(a).fresh_leader().user(), before.user());
    assert!(
        Address::parse("no-at-sign").is_none()
            && Address::parse("a@b").is_none()
            && Address::parse("a b@c.d").is_none()
    );
}
