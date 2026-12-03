//! AM3-WP6's GitHub App manifest flow on real `graftyard_raft::Member`s (`crate::manifest`): a Claude-like manifest's
//! registration, the conversion answering exactly once with a key that verifies against the committed record, an
//! expired code refused, the owner rule, and an owner's fold that never used the flow keeping its bytes.

mod common;

use common::world::{FreshLeader, OPS, World};
use common::{A, B, C, acct};
use graftyard_identity::appauth::{app_key, client_secret_ok, secret_hash, sign_app_jwt, verify_app_jwt};
use graftyard_identity::manifest::{self, MANIFEST_CODE_TTL, code_hash, code_owner, new_code};
use graftyard_identity::{
    AUTHZ_FORMAT_V21, Access, AccountKind, AccountTombstone, ActionsSubstitution, AppId, AuthzCmd, AuthzErr, AuthzFold,
    AuthzOp, AuthzRead, IdBlock, NameKey, NamesCmd, NamesErr, NamesOp, NamesOut, NamesRead, OrgRole, RsaPublic,
    SubstitutionRows, TombstoneRows, TwoFactorRows, UserId, account_shard, name_shard,
};
use graftyard_raft::{CommitError, codec};
use graftyard_types::{AccountId, ChainId, CredentialShard, Timestamp};
use serde_json::json;

fn refused<O: std::fmt::Debug, E: std::fmt::Debug>(r: Result<graftyard_raft::Acked<O>, CommitError<E>>) -> E {
    match r {
        Err(CommitError::Refused { err, .. }) => err,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn as_user(u: AccountId) -> CredentialShard {
    CredentialShard { account: Some(u), key: None }
}

/// Claude Code's GHES manifest (`tests/m0/wp15/l007-vendor.ts`, from code.claude.com's GHES page).
fn claude() -> serde_json::Value {
    json!({
        "name": "Claude", "url": "https://claude.ai",
        "hook_attributes": { "url": "https://hooks.example/claude" },
        "redirect_url": "https://vendor.example/claude/callback", "public": false,
        "default_permissions": { "contents": "write", "pull_requests": "write", "issues": "write", "checks": "write",
            "actions": "read", "statuses": "read", "repository_hooks": "write", "metadata": "read", "members": "read" },
        "default_events": ["pull_request", "issue_comment", "pull_request_review_comment", "pull_request_review",
            "check_run", "status"],
    })
}

/// An opened account with an id block, and its `Account` row, which a credential naming it needs.
fn open(w: &mut World, owner: AccountId, kind: AccountKind) {
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind, enterprise: None } }).unwrap();
    let g = w.authz(owner);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 60 + (owner.0.0 % 7) as u32).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
    account(w, owner);
}

fn account(w: &mut World, a: AccountId) {
    let op = NamesOp::PutAccount { id: a, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(a)), NamesCmd { cred: OPS, op }).unwrap();
}

/// The create as the edge sends it, under `by`'s credential: the slug's claim, then `registration`'s steps. Returns
/// the App and its code.
fn create(w: &mut World, m: &manifest::Manifest, owner: AccountId, by: AccountId, random: u8) -> (AppId, String) {
    let claim = NamesCmd { cred: as_user(by), op: NamesOp::ClaimSlug { slug: m.slug.clone(), owner } };
    let NamesOut::App(id) =
        w.names_cmd(ChainId::Names(name_shard(&NameKey::AppSlug(m.slug.clone()))), claim).unwrap().out
    else {
        panic!("an App id")
    };
    let code = new_code(owner, [random; 20]);
    for s in manifest::registration(m, owner, as_user(by), id, code_hash(&code)) {
        w.step(s);
    }
    (id, code)
}

/// What the edge draws at conversion: a key pair from a PKCS#8 export, GitHub's PKCS#1 PEM, and its public half.
fn draw(seed: u64) -> (String, RsaPublic) {
    use rsa::pkcs8::EncodePrivateKey as _;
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
    let key = rsa::RsaPrivateKey::new(&mut R(seed), 1024).unwrap();
    manifest::key_pair(key.to_pkcs8_der().unwrap().as_bytes()).unwrap()
}

fn convert(code: &str, public: RsaPublic, secret: &str) -> AuthzCmd {
    let op = AuthzOp::ConvertManifest {
        code: code_hash(code),
        public,
        client_secret: secret_hash(secret),
        webhook_secret: vec![7, 7, 7].into(),
    };
    AuthzCmd { cred: OPS, op }
}

/// A Claude-like manifest registers the App it asks for: its permissions (with `metadata: read`), events, webhook URL,
/// and `public`, on the signed-in user's chain, routed by id and client id, with no key or secret until the
/// conversion. The conversion answers once: its PEM is PKCS#1, as GitHub's, and signs an App JWT the committed record
/// verifies; the client secret and wrapped webhook secret are on the record; the code's row is gone, so the second
/// conversion is refused `NoRecord`, the edge's 404. Every member agrees.
#[test]
fn a_claude_manifest_registers_and_converts_exactly_once() {
    let mut w = World::default();
    let dev = acct(0, 6, 1);
    open(&mut w, dev, AccountKind::User);
    let m = manifest::parse(&claude()).unwrap();
    let (id, code) = create(&mut w, &m, dev, dev, 1);
    assert_eq!(code_owner(&code), Some(dev), "the conversion finds the owner from the code alone");
    let f: AuthzFold = w.authz(dev).fresh_leader();
    let rec = f.app(id).expect("the record").clone();
    assert_eq!((rec.slug.as_str(), &*rec.name), ("claude", "Claude"));
    assert_eq!(rec.webhook.as_ref().map(|u| &*u.0), Some("https://hooks.example/claude"));
    assert!(!rec.public);
    let p = |k: &str| rec.permissions.0.get(k).copied();
    assert_eq!(
        (p("contents"), p("statuses"), p("metadata")),
        (Some(Access::Write), Some(Access::Read), Some(Access::Read))
    );
    assert_eq!(rec.permissions.0.len(), 9);
    let events: Vec<&str> = rec.events.iter().map(|e| &*e.0).collect();
    assert_eq!(
        events,
        ["pull_request", "issue_comment", "pull_request_review_comment", "pull_request_review", "check_run", "status"]
    );
    assert!(rec.keys.is_empty() && rec.client_secrets.is_empty() && rec.webhook_secret.is_none(), "nothing secret");
    let row = &f.actions().more.more.more.more.more.codes[&code_hash(&code)];
    assert_eq!((row.app, &*row.url.0), (id, "https://claude.ai"));
    assert_eq!(names_owner(&mut w, id), Some(dev));
    // A re-sent create writes nothing.
    let n = w.authz(dev).committed_events(A).len();
    for s in manifest::registration(&m, dev, as_user(dev), id, code_hash(&code)) {
        w.step(s);
    }
    assert_eq!(w.authz(dev).committed_events(A).len(), n, "a repeat writes no event");

    let (pem, public) = draw(0x9e37_79b9_7f4a_7c15);
    assert!(pem.starts_with("-----BEGIN RSA PRIVATE KEY-----\n"), "PKCS#1, as GitHub sends it");
    {
        use base64::Engine as _;
        use rsa::pkcs1::DecodeRsaPrivateKey as _;
        let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::engine::general_purpose::STANDARD.decode(body).unwrap();
        rsa::RsaPrivateKey::from_pkcs1_der(&der).expect("the body is PKCS#1, not PKCS#8 under its label");
    }
    let cmd = convert(&code, public, "s3cret");
    assert_eq!(graftyard_raft::Command::format(&cmd), AUTHZ_FORMAT_V21);
    w.authz_cmd(dev, cmd).unwrap();
    let f: AuthzFold = w.authz(dev).fresh_leader();
    let rec = f.app(id).unwrap();
    assert!(f.actions().more.more.more.more.more.codes.is_empty(), "the code is spent");
    assert!(client_secret_ok(&rec.client_secrets, "s3cret"));
    assert_eq!(rec.webhook_secret.as_deref(), Some(&[7u8, 7, 7][..]));
    let now = Timestamp(1_800_000_000_000);
    let jwt = sign_app_jwt(&app_key(&pem).unwrap(), id, now);
    assert_eq!(verify_app_jwt(&jwt, rec, now), Ok(id), "the PEM signs for the committed record");
    let (_, other) = draw(7);
    assert_eq!(refused(w.authz_cmd(dev, convert(&code, other, "again"))), AuthzErr::NoRecord, "second use");
    let g = w.authz(dev);
    g.settle(&mut |c| panic!("{c}"));
    for s in [A, B, C] {
        assert_eq!(g.m(s).group_fold().fold.app(id), f.app(id), "{s:?}");
    }
}

fn names_owner(w: &mut World, id: AppId) -> Option<AccountId> {
    w.names_fold(NameKey::App(id)).app_owner(id)
}

/// A code converts until `MANIFEST_CODE_TTL` after its create and is refused at it; the next create on the owner drops
/// the lapsed row. An unknown code, and one only the edge could not tell apart from a real one, are `NoRecord` too.
#[test]
fn an_expired_or_unknown_code_is_refused() {
    let mut w = World::default();
    let dev = acct(0, 6, 2);
    open(&mut w, dev, AccountKind::User);
    let m = manifest::parse(&claude()).unwrap();
    let (late, late_code) = create(&mut w, &m, dev, dev, 2);
    let mut b = claude();
    b["name"] = json!("Claude Two");
    let m2 = manifest::parse(&b).unwrap();
    let (on_time, code) = create(&mut w, &m2, dev, dev, 3);
    let ttl = MANIFEST_CODE_TTL.as_millis() as u64;
    w.authz(dev).advance(ttl - 60_000);
    w.authz_cmd(dev, convert(&code, draw(11).1, "x")).unwrap();
    assert_eq!(w.authz(dev).fresh_leader().app(on_time).unwrap().keys.len(), 1, "converted inside the hour");
    w.authz(dev).advance(60_000);
    assert_eq!(refused(w.authz_cmd(dev, convert(&late_code, draw(12).1, "x"))), AuthzErr::NoRecord, "expired");
    assert!(w.authz(dev).fresh_leader().app(late).unwrap().keys.is_empty());
    let unknown = new_code(dev, [9; 20]);
    assert_eq!(refused(w.authz_cmd(dev, convert(&unknown, draw(13).1, "x"))), AuthzErr::NoRecord);
    let mut b = claude();
    b["name"] = json!("Claude Three");
    create(&mut w, &manifest::parse(&b).unwrap(), dev, dev, 4);
    let f: AuthzFold = w.authz(dev).fresh_leader();
    assert!(
        !f.actions().more.more.more.more.more.codes.contains_key(&code_hash(&late_code)),
        "the lapsed row is dropped"
    );
    assert_eq!(f.actions().more.more.more.more.more.codes.len(), 1);
    for bad in ["", "zz", &late_code[..55], &format!("{late_code}0"), &"0".repeat(56)] {
        assert_eq!(code_owner(bad), None, "{bad}");
    }
}

/// The hour's edge exactly, as `decide` sees it at an entry's time: the last millisecond converts, `expires` does not.
#[test]
fn a_code_lapses_at_its_expiry_to_the_millisecond() {
    use graftyard_raft::{Command as _, Fold as _};
    let mut w = World::default();
    let dev = acct(0, 6, 7);
    open(&mut w, dev, AccountKind::User);
    let (_, code) = create(&mut w, &manifest::parse(&claude()).unwrap(), dev, dev, 6);
    let f: AuthzFold = w.authz(dev).fresh_leader();
    let expires = f.actions().more.more.more.more.more.codes[&code_hash(&code)].expires;
    let at = |t: u64| {
        let s = f.scratch_at(Timestamp(t), graftyard_raft::TierSet::CORE);
        convert(&code, draw(31).1, "x").decide(&s, &[]).map(|_| ())
    };
    assert_eq!(at(expires.0 - 1), Ok(()));
    assert_eq!(at(expires.0), Err(AuthzErr::NoRecord));
}

/// The owner is the signed-in user on `/settings/apps/new`, and on the org route the org only for its admin. The
/// leaders refuse anyone else's claim and record, and only the operator converts.
#[test]
fn only_the_user_or_an_org_admin_owns_the_app() {
    let mut w = World::default();
    let (org, admin, member, stranger) = (acct(0, 6, 3), acct(0, 6, 4), acct(0, 6, 5), acct(0, 6, 6));
    open(&mut w, org, AccountKind::Org);
    for (u, role) in [(admin, OrgRole::Admin), (member, OrgRole::Member)] {
        w.authz_cmd(org, AuthzCmd { cred: OPS, op: AuthzOp::SetMember { user: UserId(u), role: Some(role) } }).unwrap();
        account(&mut w, u);
    }
    open(&mut w, stranger, AccountKind::User);
    let f: AuthzFold = w.authz(org).fresh_leader();
    let user: AuthzFold = w.authz(stranger).fresh_leader();
    assert_eq!(manifest::owner(UserId(admin), Some(&f)), Some(org));
    assert_eq!(manifest::owner(UserId(member), Some(&f)), None, "a member is not an admin");
    assert_eq!(manifest::owner(UserId(admin), Some(&user)), None, "a user account is no org");
    assert_eq!(manifest::owner(UserId(member), None), Some(member));
    let m = manifest::parse(&claude()).unwrap();
    let slug = ChainId::Names(name_shard(&NameKey::AppSlug(m.slug.clone())));
    let claim = |by| NamesCmd { cred: as_user(by), op: NamesOp::ClaimSlug { slug: m.slug.clone(), owner: org } };
    assert_eq!(refused(w.names_cmd(slug, claim(member))), NamesErr::Forbidden);
    let (id, code) = create(&mut w, &m, org, admin, 5);
    assert_eq!(w.authz(org).fresh_leader().app(id).map(|r| r.id), Some(id));
    let mut b = claude();
    b["name"] = json!("Member App");
    let m2 = manifest::parse(&b).unwrap();
    let slug2 = ChainId::Names(name_shard(&NameKey::AppSlug(m2.slug.clone())));
    let NamesOut::App(id2) = w
        .names_cmd(slug2, NamesCmd { cred: OPS, op: NamesOp::ClaimSlug { slug: m2.slug.clone(), owner: org } })
        .unwrap()
        .out
    else {
        panic!()
    };
    let put = manifest::registration(&m2, org, as_user(member), id2, code_hash("c")).remove(0);
    let graftyard_identity::finish::Step::Authz(_, cmd) = put else { panic!() };
    assert_eq!(refused(w.authz_cmd(org, *cmd)), AuthzErr::Forbidden, "a member writes no record");
    let mut theirs = convert(&code, draw(21).1, "x");
    theirs.cred = as_user(admin);
    assert_eq!(refused(w.authz_cmd(org, theirs)), AuthzErr::Forbidden, "only the edge converts");
}

/// What a manifest may say: GitHub's field names or the web form's, `metadata: read` always, an inactive hook kept as
/// no webhook, and a 422's field for a bad one. A client that never uses the flow sees no change: an owner's fold with
/// no code row is the bytes it was before 0x12.21.
#[test]
fn manifests_parse_and_older_folds_keep_their_bytes() {
    let form = json!({ "name": "  Octo  App!  ", "homepage_url": "https://octo.example", "description": "",
        "callback_urls": ["https://octo.example/cb"], "hook_attributes": { "active": false, "url": "https://h.example",
        "secret": "" }, "permissions": { "issues": "write" }, "events": ["issues", "issues"], "public": true });
    let m = manifest::parse(&form).unwrap();
    assert_eq!((m.slug.as_str(), &*m.name, m.webhook.as_ref(), m.public), ("octo-app", "Octo  App!", None, true));
    assert_eq!(m.description, None);
    assert_eq!(m.events.len(), 1);
    assert_eq!(m.permissions.0.get("metadata"), Some(&Access::Read));
    let bad = |patch: serde_json::Value| {
        let mut v = claude();
        for (k, x) in patch.as_object().unwrap() {
            v[k] = x.clone();
        }
        manifest::parse(&v).unwrap_err()
    };
    assert_eq!(bad(json!({ "name": "" })), "name");
    assert_eq!(bad(json!({ "name": "x".repeat(35) })), "name");
    assert_eq!(bad(json!({ "url": "javascript:alert(1)" })), "url");
    assert_eq!(bad(json!({ "hook_attributes": { "url": "ftp://x" } })), "hook_attributes.url");
    assert_eq!(bad(json!({ "hook_attributes": { "url": "https://x", "secret": "mine" } })), "hook_attributes.secret");
    assert_eq!(bad(json!({ "default_permissions": { "issues": "all" } })), "default_permissions");
    assert_eq!(bad(json!({ "callback_urls": vec!["https://x"; 11] })), "callback_urls");
    // The trailing part is absent until a code is written: M7-WP10's two-factor switch keeps its bytes, and so do
    // M7-WP13's tombstone and BF-76's policy above it.
    let p = ActionsSubstitution { tags: true, pin_map: None };
    let rows = SubstitutionRows { substitution: p, more: Default::default() };
    assert_eq!(codec::to_bytes(&rows), codec::to_bytes(&p));
    let gone = AccountTombstone { retain_until: Timestamp(7), actor: acct(1, 0, 1), suspended: false };
    let tomb = TombstoneRows { account: Some(gone), more: Default::default() };
    assert_eq!(codec::to_bytes(&tomb), codec::to_bytes(&tomb.account));
    let two = TwoFactorRows { two_factor_required: true, more: Default::default() };
    assert_eq!(codec::to_bytes(&two), codec::to_bytes(&true));
    let mut with = two.clone();
    with.more.codes.insert(
        [1; 32],
        manifest::ManifestCode {
            app: AppId(graftyard_types::DbId(9)),
            expires: Timestamp(5),
            url: m.url,
            description: None,
        },
    );
    assert_eq!(codec::from_bytes::<TwoFactorRows>(&codec::to_bytes(&with)).unwrap(), with);
    assert_eq!(codec::from_bytes::<TwoFactorRows>(&codec::to_bytes(&true)).unwrap(), two);
    let mut deep = rows.clone();
    deep.more.more.more = with;
    assert_eq!(codec::from_bytes::<SubstitutionRows>(&codec::to_bytes(&deep)).unwrap(), deep);
    assert_eq!(codec::from_bytes::<SubstitutionRows>(&codec::to_bytes(&p)).unwrap(), rows);
}
