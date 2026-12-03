//! M7-WP10's second factors on real `graftyard_raft::Member`s (`build/BUILD-PLAN.md`, M7-WP10; BF-82's native half):
//! a code signs in once, a recovery code is spent once, a change to the factors needs a current one, and an org's only
//! admin keeps a factor while the org requires two. Every dependency is read through `fresh` on its own group.

mod common;

use common::acct;
use common::world::{FreshLeader, OPS, World};
use graftyard_identity::factors::{FactorKind, RECOVERY_CODES, Spend, hotp, recovery_hash, totp_step};
use graftyard_identity::{
    AccountCapture, AccountKind, AuthzCmd, AuthzErr, AuthzOp, AuthzRead, IdBlock, IdentityCmd, IdentityErr,
    IdentityFold, IdentityOp, Login, NamesCmd, NamesOp, OrgRole, UserId, WebSessionId, account_shard, install_account,
};
use graftyard_raft::CommitError;
use graftyard_types::{AccountId, ChainId, CredentialShard, Timestamp, Ulid};

fn refused<O: std::fmt::Debug, E: std::fmt::Debug>(r: Result<graftyard_raft::Acked<O>, CommitError<E>>) -> E {
    match r {
        Err(CommitError::Refused { err, .. }) => err,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn as_user(u: AccountId) -> CredentialShard {
    CredentialShard { account: Some(u), key: None }
}

fn user(w: &mut World, u: AccountId, l: &str) {
    let op = NamesOp::PutAccount { id: u, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(u)), NamesCmd { cred: OPS, op }).unwrap();
    let c = AccountCapture { login: Login::parse(l).unwrap(), kind: AccountKind::User, created: Timestamp(1) };
    w.identity_cmd(u, IdentityCmd { cred: OPS, op: IdentityOp::Create(c) }).unwrap();
}

fn open(w: &mut World, owner: AccountId) {
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::Org, enterprise: None } }).unwrap();
    let g = w.authz(owner);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 40).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
}

fn member(w: &mut World, org: AccountId, u: AccountId, role: OrgRole) {
    w.authz_cmd(org, AuthzCmd { cred: OPS, op: AuthzOp::SetMember { user: UserId(u), role: Some(role) } }).unwrap();
}

fn factors(w: &mut World, u: AccountId) -> IdentityFold {
    w.identity(u).fresh_leader()
}

const SEED: &[u8; 20] = b"12345678901234567890";
const NOW: u64 = 1_111_111_109_000;

fn code_at(ms: u64) -> String {
    format!("{:06}", hotp(SEED, ms / 30_000))
}

/// What the edge sends once a code checked: the step `totp_step` found.
fn step(ms: u64) -> Spend {
    Spend::Step(totp_step(SEED, &code_at(ms), ms, 0).unwrap())
}

fn totp() -> FactorKind {
    FactorKind::Totp { seed: SEED.to_vec().into_boxed_slice().into() }
}

fn add(u: AccountId, kind: FactorKind, proof: Option<(u32, Spend)>) -> IdentityCmd {
    IdentityCmd { cred: as_user(u), op: IdentityOp::AddFactor { kind, recovery: None, proof } }
}

/// The first factor, which brings its recovery set.
fn first(u: AccountId, kind: FactorKind, codes: &FactorKind) -> IdentityCmd {
    let FactorKind::Recovery { codes } = codes else { unreachable!() };
    IdentityCmd { cred: as_user(u), op: IdentityOp::AddFactor { kind, recovery: Some(codes.clone()), proof: None } }
}

fn use_factor(u: AccountId, n: u8, attempt: [u8; 32], id: u32, spend: Spend) -> IdentityCmd {
    let _ = u;
    IdentityCmd {
        cred: OPS,
        op: IdentityOp::UseFactor {
            attempt,
            id,
            spend,
            session: WebSessionId(Ulid::new(Timestamp(9_000), [n; 10])),
            install: install_account(),
        },
    }
}

fn attempt(w: &mut World, u: AccountId, hash: [u8; 32]) {
    let op = IdentityOp::StartAttempt { hash, started: Timestamp(NOW) };
    w.identity_cmd(u, IdentityCmd { cred: OPS, op }).unwrap();
}

fn recovery_set() -> (Vec<String>, FactorKind) {
    let texts: Vec<String> =
        (0..RECOVERY_CODES as u8).map(|i| graftyard_identity::factors::recovery_text([i, 1, 2, 3, 4])).collect();
    let codes = texts.iter().map(|t| recovery_hash(t)).collect();
    (texts, FactorKind::Recovery { codes })
}

/// A TOTP code starts one session: the same step again, an attempt used twice, and a step behind the last are all
/// refused, by the leader and by every follower's check (`common::entry` panics on a follower refusal).
#[test]
fn a_code_and_an_attempt_sign_in_once() {
    let mut w = World::default();
    let install = install_account();
    let (admin, u) = (acct(0, 2, 1), acct(0, 2, 2));
    open(&mut w, install);
    member(&mut w, install, admin, OrgRole::Admin);
    user(&mut w, u, "alice");
    // No factor yet: no attempt is owed.
    assert_eq!(
        refused(w.identity_cmd(
            u,
            IdentityCmd { cred: OPS, op: IdentityOp::StartAttempt { hash: [1; 32], started: Timestamp(0) } }
        )),
        IdentityErr::NoFactor
    );
    let (_, set) = recovery_set();
    assert_eq!(refused(w.identity_cmd(u, add(u, totp(), None))), IdentityErr::BadFactor, "the first needs its set");
    w.identity_cmd(u, first(u, totp(), &set)).unwrap();
    let f = factors(&mut w, u);
    let (id, _) = f.factors().totp().unwrap();
    assert!(f.factors().recovery().is_some(), "the first factor brought its set");
    assert!(f.factors().enabled());

    // A password alone no longer signs in.
    let password = IdentityCmd {
        cred: OPS,
        op: IdentityOp::SignIn {
            id: WebSessionId(Ulid::new(Timestamp(9_000), [99; 10])),
            method: graftyard_identity::SignInMethod::Password,
            install,
        },
    };
    assert_eq!(refused(w.identity_cmd(u, password)), IdentityErr::NeedFactor);
    attempt(&mut w, u, [1; 32]);
    attempt(&mut w, u, [2; 32]);
    w.identity_cmd(u, use_factor(u, 1, [1; 32], id, step(NOW))).unwrap();
    assert_eq!(
        refused(w.identity_cmd(u, use_factor(u, 2, [2; 32], id, step(NOW)))),
        IdentityErr::Replayed,
        "same step"
    );
    assert_eq!(
        refused(w.identity_cmd(u, use_factor(u, 3, [1; 32], id, step(NOW + 30_000)))),
        IdentityErr::NoFactor,
        "attempt used"
    );
    assert_eq!(
        refused(w.identity_cmd(u, use_factor(u, 4, [9; 32], id, step(NOW + 30_000)))),
        IdentityErr::NoFactor,
        "unknown attempt"
    );
    w.identity_cmd(u, use_factor(u, 5, [2; 32], id, step(NOW + 30_000))).unwrap();
    let f = factors(&mut w, u);
    assert_eq!(f.sessions.len(), 2);
    assert!(f.factors().attempts.is_empty());

    // Four wrong codes leave the attempt; the fifth drops it, and the right code no longer signs in on it.
    attempt(&mut w, u, [5; 32]);
    let fail = IdentityCmd { cred: OPS, op: IdentityOp::FailAttempt { hash: [5; 32] } };
    for _ in 0..4 {
        w.identity_cmd(u, fail.clone()).unwrap();
    }
    assert!(factors(&mut w, u).factors().attempts.contains_key(&[5; 32]));
    w.identity_cmd(u, fail).unwrap();
    assert!(factors(&mut w, u).factors().attempts.is_empty());
    let late = use_factor(u, 8, [5; 32], id, step(NOW + 90_000));
    assert_eq!(refused(w.identity_cmd(u, late)), IdentityErr::NoFactor);

    // Two sign-ins in one entry with the same step: the second sees the first's `Spent` and is refused.
    attempt(&mut w, u, [3; 32]);
    attempt(&mut w, u, [4; 32]);
    let mut fold = factors(&mut w, u);
    let deps = [ChainId::Authz(install), ChainId::Names(account_shard(u))].map(|c| (c, w.read(c)));
    let out = common::entry(
        &mut fold,
        &[use_factor(u, 6, [3; 32], id, step(NOW + 60_000)), use_factor(u, 7, [4; 32], id, step(NOW + 60_000))],
        &deps,
    );
    assert!(out[0].is_ok());
    assert_eq!(out[1].as_ref().unwrap_err(), &IdentityErr::Replayed);

    // A security key: one that keeps no counter (0) signs in each time; one that counts only signs in forward.
    let key = |n: u8| FactorKind::WebAuthn {
        credential: vec![n; 16].into_boxed_slice(),
        public: [&[4u8][..], &[n; 64][..]].concat().into_boxed_slice(),
        name: "key".into(),
    };
    let proof = Some((id, step(NOW + 120_000)));
    w.identity_cmd(u, add(u, key(1), proof)).unwrap();
    let k = factors(&mut w, u).factors().key(&[1; 16]).unwrap().0;
    for (n, h) in [(10u8, [10u8; 32]), (11, [11; 32])] {
        attempt(&mut w, u, h);
        w.identity_cmd(u, use_factor(u, n, h, k, Spend::Counter(0))).unwrap();
    }
    attempt(&mut w, u, [12; 32]);
    attempt(&mut w, u, [13; 32]);
    attempt(&mut w, u, [14; 32]);
    w.identity_cmd(u, use_factor(u, 12, [12; 32], k, Spend::Counter(7))).unwrap();
    assert_eq!(refused(w.identity_cmd(u, use_factor(u, 13, [13; 32], k, Spend::Counter(7)))), IdentityErr::Replayed);
    assert_eq!(refused(w.identity_cmd(u, use_factor(u, 13, [13; 32], k, Spend::Counter(6)))), IdentityErr::Replayed);
    w.identity_cmd(u, use_factor(u, 14, [14; 32], k, Spend::Counter(8))).unwrap();
}

/// A recovery code is spent once; a set needs a factor to recover, a new set replaces the old, and a change to the
/// factors once one exists needs proof of a current one.
#[test]
fn a_recovery_code_counts_once_and_changes_need_a_factor() {
    let mut w = World::default();
    let install = install_account();
    let (admin, u) = (acct(0, 2, 1), acct(0, 2, 2));
    open(&mut w, install);
    member(&mut w, install, admin, OrgRole::Admin);
    user(&mut w, u, "alice");
    let (texts, set) = recovery_set();
    assert_eq!(refused(w.identity_cmd(u, add(u, set.clone(), None))), IdentityErr::BadFactor, "nothing to recover");
    w.identity_cmd(u, first(u, totp(), &set)).unwrap();
    let totp_id = factors(&mut w, u).factors().totp().unwrap().0;
    assert_eq!(refused(w.identity_cmd(u, add(u, set.clone(), None))), IdentityErr::NeedFactor);
    // Another account cannot change these factors.
    let other = acct(0, 2, 3);
    user(&mut w, other, "mallory");
    let bad = IdentityCmd {
        cred: as_user(other),
        op: IdentityOp::AddFactor { kind: set.clone(), recovery: None, proof: None },
    };
    assert_eq!(refused(w.identity_cmd(u, bad)), IdentityErr::Forbidden);
    let rec = factors(&mut w, u).factors().recovery().unwrap().0;

    let spend = Spend::Recovery(recovery_hash(&texts[3].to_uppercase()));
    attempt(&mut w, u, [1; 32]);
    attempt(&mut w, u, [2; 32]);
    w.identity_cmd(u, use_factor(u, 1, [1; 32], rec, spend)).unwrap();
    assert_eq!(refused(w.identity_cmd(u, use_factor(u, 2, [2; 32], rec, spend))), IdentityErr::Replayed);
    let foreign = Spend::Recovery(recovery_hash("00000-00000"));
    assert_eq!(refused(w.identity_cmd(u, use_factor(u, 2, [2; 32], rec, foreign))), IdentityErr::Replayed);

    // A new set replaces the old, and the old set's codes no longer sign in.
    let (texts2, set2) = {
        let texts: Vec<String> =
            (0..RECOVERY_CODES as u8).map(|i| graftyard_identity::factors::recovery_text([i, 9, 9, 9, 9])).collect();
        let codes = texts.iter().map(|t| recovery_hash(t)).collect();
        (texts, FactorKind::Recovery { codes })
    };
    w.identity_cmd(u, add(u, set2, Some((totp_id, step(NOW + 30_000))))).unwrap();
    let f = factors(&mut w, u);
    let rec2 = f.factors().recovery().unwrap().0;
    assert_ne!(rec, rec2);
    assert_eq!(f.factors().factors.len(), 2, "the TOTP seed and one set");
    let old = Spend::Recovery(recovery_hash(&texts[4]));
    assert_eq!(refused(w.identity_cmd(u, use_factor(u, 3, [2; 32], rec, old))), IdentityErr::NoFactor);
    w.identity_cmd(u, use_factor(u, 3, [2; 32], rec2, Spend::Recovery(recovery_hash(&texts2[0])))).unwrap();

    // Removing the last TOTP seed or key drops the set with it.
    let rm = IdentityCmd {
        cred: as_user(u),
        op: IdentityOp::RemoveFactor { id: totp_id, proof: Some((totp_id, step(NOW + 60_000))) },
    };
    w.identity_cmd(u, rm).unwrap();
    let f = factors(&mut w, u);
    assert!(f.factors().factors.is_empty());
    assert!(!f.factors().enabled());
}

/// GHES: an org's only owner cannot remove their last factor while the org requires two; once a second owner
/// exists, or the org stops requiring them, the removal goes through. The hold needs a factor to be written.
#[test]
fn the_only_admin_of_a_requiring_org_keeps_a_factor() {
    let mut w = World::default();
    let (org, owner, second) = (acct(0, 9, 1), acct(0, 2, 1), acct(0, 2, 2));
    open(&mut w, org);
    member(&mut w, org, owner, OrgRole::Admin);
    user(&mut w, owner, "owner");
    let hold = |on| IdentityCmd { cred: OPS, op: IdentityOp::HoldForOrg { org, on } };
    assert_eq!(refused(w.identity_cmd(owner, hold(true))), IdentityErr::NeedFactor);
    let (_, codes) = recovery_set();
    w.identity_cmd(owner, first(owner, totp(), &codes)).unwrap();
    let id = factors(&mut w, owner).factors().totp().unwrap().0;
    w.identity_cmd(owner, hold(true)).unwrap();
    // A member cannot set the requirement; the owner can.
    user(&mut w, second, "second");
    member(&mut w, org, second, OrgRole::Member);
    let set = |u, on| AuthzCmd { cred: as_user(u), op: AuthzOp::SetTwoFactorRequired { on } };
    assert_eq!(refused(w.authz_cmd(org, set(second, true))), AuthzErr::Forbidden);
    w.authz_cmd(org, set(owner, true)).unwrap();
    assert!(w.authz(org).fresh_leader().policy().two_factor_required);

    let rm = |s: u64| IdentityCmd {
        cred: as_user(owner),
        op: IdentityOp::RemoveFactor { id, proof: Some((id, step(NOW + s * 30_000))) },
    };
    assert_eq!(refused(w.identity_cmd(owner, rm(0))), IdentityErr::SoleAdmin);
    member(&mut w, org, second, OrgRole::Admin);
    let f = factors(&mut w, owner);
    assert!(f.factors().enabled());
    // A second admin: the removal goes through (the step was not spent by the refusal).
    w.identity_cmd(owner, rm(0)).unwrap();
    assert!(!factors(&mut w, owner).factors().enabled());

    // The requirement off: the only admin may remove their factor again.
    w.identity_cmd(owner, first(owner, totp(), &codes)).unwrap();
    let id = factors(&mut w, owner).factors().totp().unwrap().0;
    member(&mut w, org, second, OrgRole::Member);
    let rm2 = IdentityCmd {
        cred: as_user(owner),
        op: IdentityOp::RemoveFactor { id, proof: Some((id, step(NOW + 30_000))) },
    };
    assert_eq!(refused(w.identity_cmd(owner, rm2.clone())), IdentityErr::SoleAdmin);
    w.authz_cmd(org, set(owner, false)).unwrap();
    w.identity_cmd(owner, rm2).unwrap();
}
