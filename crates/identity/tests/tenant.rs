//! M7-WP3's per-tenant App keys (`graftyard_identity::tenant`; `decisions/DECISIONS.md`, "`tenant-app-keys`") on real
//! `graftyard_raft::Member`s: `SetTenantAppKey` on two tenants' chains, the key each installation's token request then
//! verifies against, and the op's history replayed on a fresh follower.

mod common;

use common::acct;
use common::world::{FreshLeader, OPS, World};
use graftyard_identity::appauth::{AppJwtError, sign_app_jwt};
use graftyard_identity::stateless::{AccessTokenRequest, TokenRequestError, access_token_grant};
use graftyard_identity::tenant::installation_keys;
use graftyard_identity::{
    Access, AccountKind, AppId, AppKey, AppRecord, AuthzCmd, AuthzErr, AuthzFold, AuthzOp, AuthzOut, AuthzRead,
    ClientId, IdBlock, InstallationId, InstallationRow, NameKey, NamesCmd, NamesOp, OrgRole, PermissionSet, RepoName,
    RepoScope, RsaPublic, Slug, UserId, account_shard,
};
use graftyard_raft::CommitError;
use graftyard_types::{AccountId, ChainId, CredentialShard, DbId, Timestamp};
use rsa::pkcs8::EncodePublicKey as _;
use smallvec::smallvec;

fn refused<O: std::fmt::Debug, E: std::fmt::Debug>(r: Result<graftyard_raft::Acked<O>, CommitError<E>>) -> E {
    match r {
        Err(CommitError::Refused { err, .. }) => err,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A key from a seeded generator, as `appauth`'s tests make one, so no key file is kept.
fn key(seed: u64) -> rsa::RsaPrivateKey {
    struct R(u64);
    impl rsa::rand_core::RngCore for R {
        fn next_u32(&mut self) -> u32 {
            self.next_u64() as u32
        }
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn fill_bytes(&mut self, d: &mut [u8]) {
            d.iter_mut().for_each(|b| *b = self.next_u64() as u8);
        }
        fn try_fill_bytes(&mut self, d: &mut [u8]) -> Result<(), rsa::rand_core::Error> {
            self.fill_bytes(d);
            Ok(())
        }
    }
    impl rsa::rand_core::CryptoRng for R {}
    rsa::RsaPrivateKey::new(&mut R(seed), 1024).expect("a key")
}

fn app_key(k: &rsa::RsaPrivateKey, id: i64) -> AppKey {
    let der = k.to_public_key().to_public_key_der().unwrap();
    AppKey { id: DbId(id), public: RsaPublic(der.as_bytes().into()), created: Timestamp(5) }
}

fn perms() -> PermissionSet {
    PermissionSet([("contents".into(), Access::Write), ("metadata".into(), Access::Read)].into_iter().collect())
}

fn open(w: &mut World, owner: AccountId) {
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::Org, enterprise: None } }).unwrap();
    let g = w.authz(owner);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 60 + (owner.0.0 % 7) as u32).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
}

fn set(w: &mut World, owner: AccountId, app: AppId, key: Option<AppKey>) -> Result<AuthzOut, AuthzErr> {
    match w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::SetTenantAppKey { app, key } }) {
        Ok(a) => Ok(a.out),
        e => Err(refused(e)),
    }
}

/// A cell's `graftyard-workspace` App, registered on its owner with the cell's own key, and installed on two tenants.
struct Cell {
    w: World,
    rec: AppRecord,
    cell: rsa::RsaPrivateKey,
    tenants: [(AccountId, InstallationId); 2],
}

fn cell() -> Cell {
    let mut w = World::default();
    let owner = acct(0, 5, 1);
    let (a, b) = (acct(0, 5, 2), acct(0, 5, 3));
    for o in [owner, a, b] {
        open(&mut w, o);
    }
    let cell = key(0x51_7e_c0_de);
    let slug = Slug::parse("graftyard-workspace").unwrap();
    let app =
        match w.names_on(NameKey::AppSlug(slug.clone()), NamesOp::ClaimSlug { slug: slug.clone(), owner }).unwrap().out
        {
            graftyard_identity::NamesOut::App(a) => a,
            o => panic!("{o:?}"),
        };
    let rec = AppRecord {
        id: app,
        slug,
        name: "graftyard-workspace".into(),
        client: ClientId::for_app(app),
        keys: smallvec![app_key(&cell, 1)],
        permissions: perms(),
        events: smallvec![],
        webhook: None,
        webhook_secret: None,
        client_secrets: smallvec![],
        callbacks: smallvec![],
        public: true,
    };
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::PutApp { record: Box::new(rec.clone()) } }).unwrap();
    w.names_on(NameKey::App(app), NamesOp::RegisterApp { app, owner }).unwrap();
    let mut tenants = [(a, InstallationId(DbId(8_001))), (b, InstallationId(DbId(8_002)))];
    for (t, id) in &mut tenants {
        w.names_on(NameKey::Installation(*id), NamesOp::RegisterInstallation { id: *id, app, owner: *t }).unwrap();
        let row = InstallationRow { app, repos: RepoScope::All, permissions: perms() };
        w.authz_cmd(*t, AuthzCmd { cred: OPS, op: AuthzOp::Install { id: *id, row, app_owner: owner } }).unwrap();
    }
    Cell { w, rec, cell, tenants }
}

/// Each tenant's key mints for its own installations only, and a key bound to A verifies nowhere but A. Under managed
/// mode the cell's own key reaches no tenant; without managed mode an owner with no tenant key takes the record's keys,
/// as before.
#[test]
fn a_tenant_key_mints_only_for_its_own_tenant() {
    let Cell { mut w, rec, cell, tenants: [(a, ia), (b, ib)] } = cell();
    let (ka, kb) = (key(0xa11ce), key(0xb0b));
    assert_eq!(set(&mut w, a, rec.id, Some(app_key(&ka, 1))), Ok(AuthzOut::Done));
    assert_eq!(set(&mut w, b, rec.id, Some(app_key(&kb, 1))), Ok(AuthzOut::Done));
    let now = Timestamp(1_800_000_000_000);
    let (fa, fb): (AuthzFold, AuthzFold) = (w.authz(a).fresh_leader(), w.authz(b).fresh_leader());
    let req = AccessTokenRequest::default();
    let none = |_: &str| None;
    let grant = |jwt: &str, fold: &AuthzFold, id, managed| {
        let r = installation_keys(&rec, fold.tenant_key(rec.id), managed);
        access_token_grant(jwt, &r, id, fold, &req, &none, now)
    };
    let (ja, jb, jc) =
        (sign_app_jwt(&ka, rec.id, now), sign_app_jwt(&kb, rec.id, now), sign_app_jwt(&cell, rec.id, now));
    for managed in [true, false] {
        assert!(grant(&ja, &fa, ia, managed).is_ok(), "A's key mints for A, managed {managed}");
        assert!(grant(&jb, &fb, ib, managed).is_ok(), "B's key mints for B, managed {managed}");
        assert_eq!(grant(&ja, &fb, ib, managed), Err(TokenRequestError::Jwt(AppJwtError::Signature)), "A on B");
        assert_eq!(grant(&jb, &fa, ia, managed), Err(TokenRequestError::Jwt(AppJwtError::Signature)), "B on A");
        assert_eq!(
            grant(&jc, &fa, ia, managed),
            Err(TokenRequestError::Jwt(AppJwtError::Signature)),
            "the cell's on A"
        );
    }
    // A's key on B's installation id read through A's fold finds no installation: an id names one owner's row.
    assert_eq!(grant(&ja, &fa, ib, true), Err(TokenRequestError::NoInstallation));
    // Dropped: under managed mode A takes no JWT at all; without it, the record's keys again.
    assert_eq!(set(&mut w, a, rec.id, None), Ok(AuthzOut::Done));
    let fa: AuthzFold = w.authz(a).fresh_leader();
    assert_eq!(fa.tenant_key(rec.id), None);
    assert_eq!(grant(&ja, &fa, ia, true), Err(TokenRequestError::Jwt(AppJwtError::Signature)));
    assert_eq!(grant(&jc, &fa, ia, true), Err(TokenRequestError::Jwt(AppJwtError::Signature)), "managed: no fallback");
    assert!(grant(&jc, &fa, ia, false).is_ok(), "not managed: the record's key, as before");
}

/// Only the operator sets a key, only on an opened chain, and only an RSA public key; a key already held writes
/// nothing.
#[test]
fn set_tenant_app_key_refusals() {
    let Cell { mut w, rec, tenants: [(a, _), _], .. } = cell();
    let k = app_key(&key(7), 1);
    let admin = CredentialShard { account: Some(acct(0, 5, 9)), key: None };
    let op = NamesOp::PutAccount { id: acct(0, 5, 9), suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(acct(0, 5, 9))), NamesCmd { cred: OPS, op }).unwrap();
    // An org admin, so the refusal is the op's operator rule and not the chain's membership check.
    let op = AuthzOp::SetMember { user: UserId(acct(0, 5, 9)), role: Some(OrgRole::Admin) };
    w.authz_cmd(a, AuthzCmd { cred: OPS, op }).unwrap();
    let op = AuthzOp::SetTenantAppKey { app: rec.id, key: Some(k.clone()) };
    assert_eq!(refused(w.authz_cmd(a, AuthzCmd { cred: admin, op })), AuthzErr::Forbidden);
    assert_eq!(set(&mut w, acct(0, 5, 7), rec.id, Some(k.clone())), Err(AuthzErr::NotOpened));
    let junk = AppKey { public: RsaPublic(Box::from(&b"not a key"[..])), ..k.clone() };
    assert_eq!(set(&mut w, a, rec.id, Some(junk)), Err(AuthzErr::BadRecord));
    assert_eq!(set(&mut w, a, rec.id, Some(k.clone())), Ok(AuthzOut::Done));
    let before = w.authz(a).committed_events(common::A).len();
    assert_eq!(set(&mut w, a, rec.id, Some(k)), Ok(AuthzOut::Done));
    assert_eq!(w.authz(a).committed_events(common::A).len(), before, "a re-send writes nothing");
}

/// The refusals are only in 0x12.23's op, so committed history holds none: an org chain's entries from before it (its
/// open, an id block, a repository, an installation) and then a key set, a refused set and a drop all verify on a fresh
/// follower in order, the follower's fold is the leader's, and a fold that never held a key keeps its bytes.
#[test]
fn committed_tenant_key_history_verifies_on_a_fresh_follower() {
    let Cell { mut w, rec, tenants: [(a, _), _], .. } = cell();
    let op = AuthzOp::CreateRepo { name: RepoName::parse("before").unwrap() };
    w.authz_cmd(a, AuthzCmd { cred: OPS, op }).unwrap();
    let before: AuthzFold = w.authz(a).fresh_leader();
    let bytes = graftyard_raft::codec::to_bytes(&before);
    assert_eq!(before.tenant_key(rec.id), None);
    let k = app_key(&key(11), 1);
    set(&mut w, a, rec.id, Some(k.clone())).unwrap();
    let junk = AppKey { public: RsaPublic(Box::from(&b"x"[..])), ..k.clone() };
    assert_eq!(set(&mut w, a, rec.id, Some(junk)), Err(AuthzErr::BadRecord));
    set(&mut w, a, rec.id, None).unwrap();
    let g = w.authz(a);
    let m = g.m(g.leader().unwrap());
    let reads = g.reads.clone();
    let mut fold = graftyard_raft::GroupFold::new(AuthzFold::new(a));
    assert_eq!(m.log_base().index.0, 0, "the whole log is in memory");
    let (mut v23, mut older) = (Vec::new(), 0);
    for (i, e) in m.log().iter().enumerate() {
        let view = graftyard_raft::FoldView {
            fold: &fold.fold,
            id_block: fold.id_block(),
            unapplied: &[],
            index: e.index,
            prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
            boot: m.digests()[0],
            reads: &reads,
            release: g.config(common::B).release,
        };
        graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("entry {:?}: {r:?}", e.index));
        fold.apply(e);
        if e.format == graftyard_identity::AUTHZ_FORMAT_V23 {
            v23.push(matches!(&e.body, graftyard_raft::EntryBody::Events(evs) if !evs.is_empty()));
        } else if fold.fold == before {
            assert_eq!(graftyard_raft::codec::to_bytes(&fold.fold), bytes, "the pre-0x12.23 fold's bytes");
            older += 1;
        }
    }
    assert!(older >= 1, "the follower reached the fold from before 0x12.23");
    assert_eq!(v23, [true, false, true], "the set, the refusal, and the drop");
    let leader: AuthzFold = w.authz(a).fresh_leader();
    assert_eq!(fold.fold, leader);
    assert_eq!(leader.tenant_key(rec.id), None);
    // Dropped, the fold is the one from before the key, byte for byte.
    assert_eq!(graftyard_raft::codec::to_bytes(&leader), bytes);
}
