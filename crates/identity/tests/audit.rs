//! The `Audit` consumer on real `graftyard_raft::Member`s (`design/SHARED.md`, "Multi-chain operations", Finisher):
//! it reads a `Names` or `Tokens` shard's log from its committed cursor, waits until an entry is a minute old,
//! finishes what that entry's commit point left unfinished, and only then moves its cursor on that shard. Every fold
//! is read through `fresh` on its own group, as the site's consumer reads it.

mod common;

use common::world::{FreshLeader, OPS, World};
use common::{A, acct, login};
use graftyard_identity::audit::{self, AuditRead, Finisher, Owed, Want};
use graftyard_identity::finish::Step;
use graftyard_identity::{
    AccountCapture, AccountKind, AppKey, AppRecord, AuthzCmd, AuthzOp, AuthzRead, ClientId, CredentialRef, Fingerprint,
    IdentityCmd, IdentityFold, IdentityOp, NameKey, NamesCmd, NamesFold, NamesOp, NamesOut, NamesRead, PermissionSet,
    RsaPublic, ScopeSet, SecretHash, Slug, TokenKind, TokensCmd, TokensFold, TokensOp, account_shard, name_shard,
    shard_of_hash,
};
use graftyard_raft::{CommitError, Record};
use graftyard_types::{AccountId, ChainId, CredentialShard, DbId, Index, Timestamp};
use smallvec::smallvec;

const MINUTE: u64 = 60_000;

fn as_user(u: AccountId) -> CredentialShard {
    CredentialShard { account: Some(u), key: None }
}

fn created(w: &mut World, u: AccountId, l: &str) {
    let op = NamesOp::PutAccount { id: u, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(u)), NamesCmd { cred: OPS, op }).unwrap();
    let c = AccountCapture { login: login(l), kind: AccountKind::User, created: Timestamp(1) };
    w.identity_cmd(u, IdentityCmd { cred: OPS, op: IdentityOp::Create(c) }).unwrap();
}

/// A fold for `chain` through `fresh` on its group, or its empty fold when no group exists yet, as the site's
/// consumer reads a chain whose group nobody created.
fn read(w: &mut World, c: ChainId) -> AuditRead {
    match c {
        ChainId::Names(_) => AuditRead::Names(w.names(c).fresh_leader()),
        ChainId::Tokens(s) => AuditRead::Tokens(w.tokens(s).fresh_leader()),
        ChainId::Authz(o) => AuditRead::Authz(w.authz(o).fresh_leader()),
        ChainId::Identity(a) => AuditRead::Identity(w.identity(a).fresh_leader()),
        other => panic!("audit reads no {other}"),
    }
}

/// Submits a step, and says whether it was refused.
fn submit(w: &mut World, s: Step) -> bool {
    match s {
        Step::Names(chain, cmd) => w.names_cmd(chain, cmd).is_err(),
        Step::Tokens(_, cmd) => w.tokens_cmd(*cmd).is_err(),
        Step::Authz(ChainId::Authz(o), cmd) => w.authz_cmd(o, *cmd).is_err(),
        Step::Identity(ChainId::Identity(a), cmd) => w.identity_cmd(a, cmd).is_err(),
        other => panic!("{other:?}"),
    }
}

/// The site's consumer for one shard, in memory: the shard leader's committed entries from the cursor, a minute
/// behind `now`, then one `Finisher` batch driven to its end. Returns the report, or `None` when nothing was due.
fn run_batch(w: &mut World, chain: ChainId, now: Timestamp) -> Option<audit::Report> {
    let (cursor, entries) = match chain {
        ChainId::Names(_) => {
            let g = w.names(chain);
            let s = g.leader().unwrap();
            let m = g.m(s);
            let commit = m.state().commit.0 as usize;
            (m.group_fold().fold.audit_cursor(), Ok(m.log()[..commit].to_vec()))
        }
        ChainId::Tokens(sh) => {
            let g = w.tokens(sh);
            let s = g.leader().unwrap();
            let m = g.m(s);
            let commit = m.state().commit.0 as usize;
            (m.group_fold().fold.audit_cursor(), Err(m.log()[..commit].to_vec()))
        }
        _ => unreachable!(),
    };
    let mut owed = Vec::new();
    let scanned = match entries {
        Ok(log) => {
            let applied = Index(log.len() as u64);
            audit::scan(
                cursor,
                applied,
                now,
                2_000,
                |i| log.get(i.0 as usize - 1).cloned(),
                |_, e| owed.extend(audit::names_owed(e)),
            )
        }
        Err(log) => {
            let ChainId::Tokens(sh) = chain else { unreachable!() };
            let fold: TokensFold = w.tokens(sh).fresh_leader();
            let applied = Index(log.len() as u64);
            audit::scan(
                cursor,
                applied,
                now,
                2_000,
                |i| log.get(i.0 as usize - 1).cloned(),
                |_, e| owed.extend(audit::tokens_owed(&fold, e)),
            )
        }
    }
    .expect("every entry is in memory");
    if scanned.through <= cursor {
        return None;
    }
    let mut f = Finisher::new(chain, now, cursor, scanned.through, owed);
    for _ in 0..200 {
        match f.want() {
            Want::Read(cs) => {
                for c in cs {
                    let fold = read(w, c);
                    f.read(c, fold);
                }
            }
            Want::Submit(s) => {
                let refused = submit(w, s);
                f.submitted(refused);
            }
            Want::Done(r) => return Some(r),
            Want::Stuck(o) => panic!("stuck on {o:?}"),
        }
    }
    panic!("the batch never finished");
}

/// A minute passes on every group: each member ticks, and whatever elections follow settle.
fn advance_all(w: &mut World, ms: u64) {
    fn tick<C: graftyard_raft::Command>(g: &mut common::Group<C>, ms: u64) {
        g.advance(ms);
        g.deliver_all();
        if g.leader().is_none() {
            g.elect(A);
        }
    }
    w.names.values_mut().for_each(|g| tick(g, ms));
    w.tokens.values_mut().for_each(|g| tick(g, ms));
    w.identity.values_mut().for_each(|g| tick(g, ms));
    w.authz.values_mut().for_each(|g| tick(g, ms));
}

fn now_of_tokens(w: &mut World, h: &[u8; 32]) -> Timestamp {
    w.tokens(shard_of_hash(h)).now
}

/// BF-35's other half: a PAT whose edge died between its `Tokens` commit and its `Identity` side is listed by the
/// consumer once a minute passed, and not before; the cursor moves past it only after the listing committed, and a
/// second run owes nothing. A PAT the edge finished costs the consumer no step.
#[test]
fn audit_lists_a_credential_its_edge_left_unlisted_once_a_minute_passed() {
    let mut w = World::default();
    let u = acct(0, 2, 1);
    created(&mut w, u, "alice");
    let (dead, done) = ([0x11; 32], [0x12; 32]);
    assert_eq!(shard_of_hash(&dead), shard_of_hash(&dead));
    for h in [dead, done] {
        let op = TokensOp::Store { hash: h, kind: TokenKind::Pat, account: u, scopes: ScopeSet(1), expires: None };
        w.tokens_cmd(TokensCmd { cred: as_user(u), op }).unwrap();
    }
    // The edge finished `done` itself.
    let add = IdentityOp::AddCredential {
        credential: CredentialRef::Token { hash: done, kind: TokenKind::Pat },
        title: "laptop".into(),
    };
    w.identity_cmd(u, IdentityCmd { cred: as_user(u), op: add }).unwrap();
    let chain = ChainId::Tokens(shard_of_hash(&dead));
    let listed = |w: &mut World| -> IdentityFold { w.identity(u).fresh_leader() };
    let pat = CredentialRef::Token { hash: dead, kind: TokenKind::Pat };
    // Inside the minute: nothing is due, nothing is listed, the cursor stays.
    let now = now_of_tokens(&mut w, &dead);
    assert_eq!(run_batch(&mut w, chain, now), None);
    assert!(!listed(&mut w).credentials.contains_key(&pat));
    // A minute later the consumer lists it, then moves its cursor.
    advance_all(&mut w, MINUTE + 1);
    let now = now_of_tokens(&mut w, &dead);
    if shard_of_hash(&dead) == shard_of_hash(&done) {
        let r = run_batch(&mut w, chain, now).expect("due");
        assert_eq!((r.owed, r.steps, r.refused), (2, 1, 0), "one listing; the finished PAT costs none");
    } else {
        let r = run_batch(&mut w, chain, now).expect("due");
        assert_eq!((r.owed, r.steps, r.refused), (1, 1, 0), "one listing");
    }
    assert!(listed(&mut w).credentials.contains_key(&pat));
    let t: TokensFold = w.tokens(shard_of_hash(&dead)).fresh_leader();
    assert!(t.audit_cursor() > Index(0));
    // The cursor's own entry is not yet a minute old; once it is, it owes nothing, and the cursor does not move past
    // it, or every cursor entry would wake the alarm for another, forever.
    let at = t.audit_cursor();
    assert_eq!(run_batch(&mut w, chain, now), None);
    advance_all(&mut w, MINUTE + 1);
    let now = now_of_tokens(&mut w, &dead);
    let r = run_batch(&mut w, chain, now).expect("the cursor's entry is due");
    assert_eq!((r.owed, r.steps), (0, 0), "nothing owed");
    let t: TokensFold = w.tokens(shard_of_hash(&dead)).fresh_leader();
    assert_eq!(t.audit_cursor(), at, "and no cursor entry");
    // A revocation's entry owes the drop, which the consumer makes.
    w.tokens_cmd(TokensCmd { cred: as_user(u), op: TokensOp::Revoke { hash: dead } }).unwrap();
    advance_all(&mut w, MINUTE + 1);
    let now = now_of_tokens(&mut w, &dead);
    run_batch(&mut w, chain, now).expect("due");
    assert!(!listed(&mut w).credentials.contains_key(&pat), "a revoked PAT is dropped");
}

/// 100 PATs and 100 SSH keys, each from an edge that died after the `Tokens` commit: all 200 are listed after one
/// consumer pass over their shards, 200 of 200, and a second pass owes none.
#[test]
fn audit_lists_every_credential_whose_edge_died_200_of_200() {
    let mut w = World::default();
    let u = acct(0, 2, 7);
    created(&mut w, u, "bulk");
    let mut creds = Vec::new();
    for i in 0..100u32 {
        let mut h = [0u8; 32];
        h[..4].copy_from_slice(&i.to_be_bytes());
        h[4] = 0x5a;
        let op = TokensOp::Store { hash: h, kind: TokenKind::Pat, account: u, scopes: ScopeSet(1), expires: None };
        w.tokens_cmd(TokensCmd { cred: as_user(u), op }).unwrap();
        creds.push(CredentialRef::Token { hash: h, kind: TokenKind::Pat });
        let mut f = [0u8; 32];
        f[..4].copy_from_slice(&i.to_be_bytes());
        f[4] = 0x6b;
        let op = TokensOp::AddSshKey { fingerprint: Fingerprint(f), account: u, repo: None };
        w.tokens_cmd(TokensCmd { cred: as_user(u), op }).unwrap();
        creds.push(CredentialRef::SshKey(Fingerprint(f)));
    }
    advance_all(&mut w, MINUTE + 1);
    let shards: std::collections::BTreeSet<_> = creds.iter().map(|c| c.shard()).collect();
    for s in &shards {
        let now = w.tokens(*s).now;
        run_batch(&mut w, ChainId::Tokens(*s), now).expect("due");
    }
    let f: IdentityFold = w.identity(u).fresh_leader();
    let listed = creds.iter().filter(|c| f.credentials.contains_key(c)).count();
    assert_eq!(listed, 200, "listed by the consumer");
    advance_all(&mut w, MINUTE + 1);
    for s in &shards {
        let now = w.tokens(*s).now;
        let r = run_batch(&mut w, ChainId::Tokens(*s), now).expect("the cursor entries are due");
        assert_eq!((r.owed, r.steps), (0, 0), "nothing owed twice");
    }
}

/// A batch whose attempt died after its step committed but before the cursor moved runs again from the committed
/// cursor under a new leader, and finishes with nothing done twice.
#[test]
fn a_batch_lost_before_its_cursor_runs_again_from_the_cursor_under_a_new_leader() {
    let mut w = World::default();
    let u = acct(0, 2, 9);
    created(&mut w, u, "carol");
    let h = [0x33; 32];
    let op = TokensOp::Store { hash: h, kind: TokenKind::Pat, account: u, scopes: ScopeSet(1), expires: None };
    w.tokens_cmd(TokensCmd { cred: as_user(u), op }).unwrap();
    advance_all(&mut w, MINUTE + 1);
    let chain = ChainId::Tokens(shard_of_hash(&h));
    // The first attempt is lost right after its first step committed: the listing, so the cursor has not moved.
    let (log, cursor) = {
        let g = w.tokens(shard_of_hash(&h));
        let m = g.m(g.leader().unwrap());
        (m.log()[..m.state().commit.0 as usize].to_vec(), m.group_fold().fold.audit_cursor())
    };
    let fold: TokensFold = w.tokens(shard_of_hash(&h)).fresh_leader();
    let now = w.tokens(shard_of_hash(&h)).now;
    let mut owed = Vec::new();
    let scanned = audit::scan(
        cursor,
        Index(log.len() as u64),
        now,
        2_000,
        |i| log.get(i.0 as usize - 1).cloned(),
        |_, e| owed.extend(audit::tokens_owed(&fold, e)),
    )
    .unwrap();
    let mut f = Finisher::new(chain, now, cursor, scanned.through, owed);
    loop {
        match f.want() {
            Want::Read(cs) => {
                for c in cs {
                    let fold = read(&mut w, c);
                    f.read(c, fold);
                }
            }
            Want::Submit(s) => {
                submit(&mut w, s);
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    let t: TokensFold = w.tokens(shard_of_hash(&h)).fresh_leader();
    assert_eq!(t.audit_cursor(), Index(0), "the cursor moves only after the work it covers");
    // A new leader on the shard: its consumer starts at the committed cursor and owes nothing but the cursor.
    let g = w.tokens(shard_of_hash(&h));
    let old = g.leader().unwrap();
    g.crash(old);
    g.elect_after_promises(common::SITES[(old.0 as usize + 1) % 3]);
    g.restart(old);
    let now = w.tokens(shard_of_hash(&h)).now;
    let r = run_batch(&mut w, chain, now).expect("due again");
    assert_eq!((r.owed, r.steps, r.refused), (1, 0, 0), "the listing is planned to nothing; only the cursor moves");
    let id: IdentityFold = w.identity(u).fresh_leader();
    assert_eq!(id.credentials.len(), 1);
    let t: TokensFold = w.tokens(shard_of_hash(&h)).fresh_leader();
    assert_eq!(t.audit_cursor(), scanned.through.max(t.audit_cursor()));
    assert!(t.audit_cursor() >= scanned.through);
}

fn app_record(app: graftyard_identity::AppId, slug: &Slug) -> AppRecord {
    AppRecord {
        id: app,
        slug: slug.clone(),
        name: "Builder".into(),
        client: ClientId::for_app(app),
        keys: smallvec![AppKey { id: DbId(1), public: RsaPublic(vec![0x30, 0x82].into()), created: Timestamp(5) }],
        permissions: PermissionSet::default(),
        events: smallvec![],
        webhook: None,
        webhook_secret: None,
        client_secrets: smallvec![SecretHash([7; 32])],
        callbacks: smallvec![],
        public: false,
    }
}

/// An App registration whose edge died after `PutApp` is finished by the consumer from the slug shard's log, and one
/// whose edge died right after the claim is aborted: its App is closed and its slug released. A login claimed by a
/// signup whose edge died is given its `AccountLogin` row.
#[test]
fn audit_finishes_app_registrations_and_login_rows_from_the_names_log() {
    let mut w = World::default();
    let owner = acct(0, 9, 1);
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::Org, enterprise: None } }).unwrap();
    let claim = |w: &mut World, s: &Slug| match w
        .names_on(NameKey::AppSlug(s.clone()), NamesOp::ClaimSlug { slug: s.clone(), owner })
        .unwrap()
        .out
    {
        NamesOut::App(a) => a,
        o => panic!("{o:?}"),
    };
    let built = Slug::parse("builder").unwrap();
    let app = claim(&mut w, &built);
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::PutApp { record: Box::new(app_record(app, &built)) } })
        .unwrap();
    let dead = Slug::parse("orphan").unwrap();
    let orphan = claim(&mut w, &dead);
    // A signup whose edge died after `ClaimLogin`.
    let k = NameKey::Login(login("Dora").key());
    let a = match w
        .names_on(k.clone(), NamesOp::ClaimLogin { login: login("Dora"), kind: AccountKind::User, account: None })
        .unwrap()
        .out
    {
        NamesOut::Account(a) => a,
        o => panic!("{o:?}"),
    };
    advance_all(&mut w, MINUTE + 1);
    let mut chains = vec![
        ChainId::Names(name_shard(&NameKey::AppSlug(built.clone()))),
        ChainId::Names(name_shard(&NameKey::AppSlug(dead.clone()))),
        ChainId::Names(name_shard(&k)),
    ];
    chains.dedup();
    for c in &chains {
        let now = w.names(*c).now;
        run_batch(&mut w, *c, now);
    }
    let f = w.names_fold(NameKey::App(app));
    assert_eq!(f.app_owner(app), Some(owner), "RegisterApp finished");
    let f = w.names_fold(NameKey::Client(ClientId::for_app(app)));
    assert!(f.client(&ClientId::for_app(app)).is_some(), "RegisterClient finished");
    let az = w.authz(owner).fresh_leader();
    assert!(az.app_closed(orphan), "the orphan claim's App is closed");
    assert_eq!(w.names_fold(NameKey::AppSlug(dead.clone())).slug(&dead), None, "and its slug released");
    let home: NamesFold = w.names(ChainId::Names(account_shard(a))).fresh_leader();
    assert_eq!(home.account_login(a).map(|l| l.key()), Some(login("Dora").key()), "the login row");
}

/// Only the operator moves the cursor, it never moves back, and a release that reads only formats 1 and 2 answers
/// `Unsupported` to the cursor command instead of deciding it. The new events keep stable tags.
#[test]
fn the_audit_cursor_is_operator_only_monotone_and_format_3() {
    let mut w = World::default();
    let u = acct(0, 2, 3);
    let shard = shard_of_hash(&[1; 32]);
    let op = |through| TokensOp::AuditCursor { shard, through: Index(through) };
    let put = NamesOp::PutAccount { id: u, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(u)), NamesCmd { cred: OPS, op: put }).unwrap();
    assert!(matches!(
        w.tokens_cmd(TokensCmd { cred: as_user(u), op: op(5) }),
        Err(CommitError::Refused { err: graftyard_identity::TokensErr::Forbidden, .. })
    ));
    w.tokens_cmd(TokensCmd { cred: OPS, op: op(5) }).unwrap();
    let before = w.tokens(shard).committed_events(A).len();
    w.tokens_cmd(TokensCmd { cred: OPS, op: op(3) }).unwrap();
    assert_eq!(w.tokens(shard).committed_events(A).len(), before, "behind the cursor: no event");
    let t: TokensFold = w.tokens(shard).fresh_leader();
    assert_eq!(t.audit_cursor(), Index(5));
    let ns = account_shard(u);
    let nop = |through| NamesCmd { cred: OPS, op: NamesOp::AuditCursor { shard: ns, through: Index(through) } };
    w.names_cmd(ChainId::Names(ns), nop(7)).unwrap();
    let user = NamesCmd { cred: as_user(u), op: NamesOp::AuditCursor { shard: ns, through: Index(9) } };
    assert!(matches!(
        w.names_cmd(ChainId::Names(ns), user),
        Err(CommitError::Refused { err: graftyard_identity::NamesErr::Forbidden, .. })
    ));
    let f: NamesFold = w.names(ChainId::Names(ns)).fresh_leader();
    assert_eq!(f.audit_cursor(), Index(7));
    // A member of the previous release reads no format 3.
    let mut old: common::Group<TokensCmd> = common::Group::reading(
        ChainId::Tokens(shard),
        vec![graftyard_identity::TOKENS_FORMAT, graftyard_identity::TOKENS_FORMAT_V2],
        TokensFold::new(shard),
    );
    old.elect(A);
    assert!(matches!(
        old.commit(A, 1, TokensCmd { cred: OPS, op: op(1) }),
        Err(graftyard_raft::CallError::Unsupported(_))
    ));
    let mut v = Vec::new();
    graftyard_identity::TokensEvent::AuditCursor { through: Index(5) }.encode(&mut v);
    assert_eq!(v, [12, 0, 0, 0, 0, 0, 0, 0, 5]);
    let mut v = Vec::new();
    graftyard_identity::NamesEvent::AuditCursor { through: Index(7) }.encode(&mut v);
    assert_eq!(v, [13, 0, 0, 0, 0, 0, 0, 0, 7]);
}

/// A fold with M3 rows and no cursor keeps the bytes `main` (0e7456a) wrote, so a release with the cursor reads the
/// previous release's blobs and writes the same ones until the cursor first moves; a moved cursor round-trips.
#[test]
fn fold_blobs_without_a_cursor_keep_the_previous_releases_bytes() {
    use graftyard_raft::codec;
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let mut t = TokensFold::new(graftyard_types::TokenShard(0));
    t.more.verifying.insert(
        graftyard_identity::Kid(1),
        graftyard_identity::VerifyingKeyRow { key: graftyard_identity::Ed25519Public([3; 32]), retired: None },
    );
    t.more.jtis.insert(graftyard_identity::Jti(graftyard_types::Ulid(9)), Timestamp(77));
    let mut n = NamesFold::new(graftyard_types::NameShard(5));
    n.more.account_logins.insert(acct(0, 3, 0), login("Octo"));
    assert_eq!(
        hex(&codec::to_bytes(&t)),
        "0101000001000000011a30303030303030303030303030303030303030303030303030394d000101030303030303030303030303030303\
         03030303030303030303030303030303030000"
    );
    assert_eq!(hex(&codec::to_bytes(&n)), "0101050000000000000101808018044f63746f00000000000000");
    t.more.more = Index(41);
    n.more.more.cursor = Index(42);
    assert_eq!(codec::from_bytes::<TokensFold>(&codec::to_bytes(&t)).unwrap(), t);
    assert_eq!(codec::from_bytes::<NamesFold>(&codec::to_bytes(&n)).unwrap(), n);
    let _ = Owed::Login { account: acct(0, 3, 0), key: login("Octo").key() };
}

// ---- transfers and enterprise changes, from the destination's `Authz` log (format 0x12.4) ----

use graftyard_identity::audit::RepoRead;
use graftyard_identity::finish::{RepoLife, RepoStep};
use graftyard_identity::{AuthzFold, OrgRole, RepoEntry, RepoName, UserId};
use graftyard_types::{PlacementName, PlacementRecord, RepoId, SiteId};

/// The repository chain as the consumer sees it: its settings owner and enterprise and its group's sites, which
/// `Step::Repo` changes the way the site's move route and the transfer `Settings` (32.10) do.
#[derive(Clone)]
struct RepoChain {
    read: RepoRead,
    /// Every step performed, in order.
    steps: Vec<RepoStep>,
    /// A repository chain whose create's `InitRepo` never commits.
    refuse_init: bool,
    /// The committed `RepoOwner` observed each time an `Init` was submitted.
    repo_owner_at_init: Vec<Option<AccountId>>,
}

fn placed(w: &mut World, owner: AccountId, sites: [u8; 3]) -> PlacementRecord {
    let record = PlacementRecord {
        name: PlacementName::Tri,
        sites: sites.iter().map(|s| SiteId(*s)).collect(),
        home: SiteId(sites[0]),
        generation: 1,
        moving_from: None,
        at: Timestamp(1),
    };
    let op = NamesOp::InitPlacement { owner, record: record.clone() };
    w.names_cmd(ChainId::Names(account_shard(owner)), NamesCmd { cred: OPS, op }).unwrap();
    record
}

fn open_org(w: &mut World, o: AccountId, admin: AccountId, enterprise: Option<AccountId>) {
    use graftyard_identity::{AccountKind, IdBlock};
    w.authz_cmd(o, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::Org, enterprise } }).unwrap();
    let g = w.authz(o);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 40 + o.0.0 as u32 % 50).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
    let set = AuthzOp::SetMember { user: UserId(admin), role: Some(OrgRole::Admin) };
    w.authz_cmd(o, AuthzCmd { cred: OPS, op: set }).unwrap();
}

/// One consumer batch over `owner`'s `Authz` log, the way the site runs it: entries a minute old from the chain's
/// cursor, each planned on fresh reads, `Step::Repo` performed on `repo`. A stuck item is returned so a test can check
/// that its cursor stayed put instead of the harness turning it into a panic.
fn authz_batch(
    w: &mut World,
    owner: AccountId,
    repo: &mut RepoChain,
    skip_cursor: bool,
) -> Result<Option<audit::Report>, Owed> {
    let g = w.authz(owner);
    let l = g.leader().unwrap();
    let now = g.now;
    let m = g.m(l);
    let commit = m.state().commit.0 as usize;
    let log = m.log()[..commit].to_vec();
    let cursor = if skip_cursor { Index(0) } else { m.group_fold().fold.audit_cursor() };
    let mut owed = Vec::new();
    let scanned = audit::scan(
        cursor,
        Index(log.len() as u64),
        now,
        2_000,
        |i| log.get(i.0 as usize - 1).cloned(),
        |_, e| owed.extend(audit::authz_owed(owner, e)),
    )
    .unwrap();
    if !audit::needs_batch(cursor, scanned.through, &owed, 0) {
        return Ok(None);
    }
    let chain = ChainId::Authz(owner);
    let mut f = Finisher::new(chain, now, cursor, scanned.through, owed);
    for _ in 0..200 {
        match f.want() {
            Want::Read(cs) => {
                for c in cs {
                    let fold = match c {
                        ChainId::Repo(_) => AuditRead::Repo(repo.read.clone()),
                        c => read(w, c),
                    };
                    f.read(c, fold);
                }
            }
            Want::Submit(Step::Repo(id, s)) => {
                let refused = match &s {
                    RepoStep::Move { to } => {
                        (repo.read.voters, repo.read.home) = (to.sites.to_vec(), to.home);
                        false
                    }
                    RepoStep::Settings { owner, enterprise } => {
                        (repo.read.owner, repo.read.enterprise) = (*owner, *enterprise);
                        false
                    }
                    RepoStep::Init { owner, enterprise, .. } => {
                        let names: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(id)))).fresh_leader();
                        repo.repo_owner_at_init.push(names.repo_owner(id));
                        if repo.refuse_init {
                            true
                        } else {
                            repo.read.life = RepoLife::Created;
                            (repo.read.owner, repo.read.enterprise) = (*owner, *enterprise);
                            false
                        }
                    }
                    RepoStep::Delete { .. } => {
                        repo.read.life = RepoLife::Deleted;
                        false
                    }
                    RepoStep::DropActions => {
                        repo.read.actions_held = false;
                        false
                    }
                    RepoStep::Fork { .. } => unreachable!("this harness has no fork chain"),
                    // A detached fork's first touch: `Genesis` on its own network, its settings, and `Created`.
                    RepoStep::Detach { owner, enterprise, .. } => {
                        repo.read.life = RepoLife::Created;
                        (repo.read.owner, repo.read.enterprise) = (*owner, *enterprise);
                        false
                    }
                    RepoStep::Undelete { .. } => {
                        repo.read.life = RepoLife::Created;
                        false
                    }
                };
                if !refused {
                    repo.steps.push(s);
                }
                f.submitted(refused);
            }
            Want::Submit(s) => {
                let refused = submit(w, s);
                f.submitted(refused);
            }
            Want::Done(r) => return Ok(Some(r)),
            Want::Stuck(o) => return Err(o),
        }
    }
    panic!("the batch never finished");
}

/// BF-30's finisher half: the edge commits the transfer's `Reserved` name on the destination's `Authz` chain and
/// dies. A minute later the consumer, scanning only that chain's log, moves the group to the destination's
/// placement, records the transfer `Settings`, makes the name `Live`, leaves the old name an `Alias`, and moves
/// `RepoOwner`, in that order; then its cursor passes the entry, and a second batch owes nothing. Within and across
/// placements.
#[test]
fn audit_alone_finishes_a_transfer_whose_finisher_died_after_reserved() {
    for other_place in [true, false] {
        let mut w = World::default();
        let (alpha, beta, admin) = (acct(0, 9, 1), acct(0, 9, 2), acct(0, 2, 1));
        let (e1, e2) = (acct(0, 9, 5), acct(0, 9, 6));
        let put = NamesOp::PutAccount { id: admin, suspended: false, sessions_not_before: Timestamp(0) };
        w.names_cmd(ChainId::Names(account_shard(admin)), NamesCmd { cred: OPS, op: put }).unwrap();
        open_org(&mut w, alpha, admin, Some(e1));
        open_org(&mut w, beta, admin, Some(e2));
        let pa = placed(&mut w, alpha, [0, 1, 2]);
        let pb = placed(&mut w, beta, if other_place { [3, 1, 2] } else { [0, 1, 2] });
        let name = RepoName::parse("tool").unwrap();
        let create = AuthzCmd { cred: as_user(admin), op: AuthzOp::CreateRepo { name: name.clone() } };
        let graftyard_identity::AuthzOut::Repo { repo, .. } = w.authz_cmd(alpha, create).unwrap().out else { panic!() };
        w.names_cmd(
            ChainId::Names(name_shard(&NameKey::Repo(repo))),
            NamesCmd { cred: OPS, op: NamesOp::RepoOwner { repo, owner: alpha } },
        )
        .unwrap();
        let mut chain = RepoChain {
            read: RepoRead {
                owner: alpha,
                enterprise: Some(e1),
                voters: pa.sites.to_vec(),
                home: pa.home,
                life: RepoLife::Created,
                actions_held: false,
            },
            steps: Vec::new(),
            refuse_init: false,
            repo_owner_at_init: Vec::new(),
        };
        // The edge's commit point, then nothing: its isolate died.
        let reserve = AuthzOp::ReserveTransfer { name: name.clone(), repo, from: alpha };
        w.authz_cmd(beta, AuthzCmd { cred: as_user(admin), op: reserve }).unwrap();
        // Inside the minute nothing is due.
        assert_eq!(authz_batch(&mut w, beta, &mut chain, false).unwrap(), None);
        advance_all(&mut w, MINUTE + 1_000);
        let r = authz_batch(&mut w, beta, &mut chain, false).unwrap().expect("a batch");
        assert_eq!(r.owed, 1);
        let moves = chain.steps.iter().filter(|s| matches!(s, RepoStep::Move { .. })).count();
        assert_eq!(moves, usize::from(other_place), "{:?}", chain.steps);
        assert_eq!(chain.steps.last(), Some(&RepoStep::Settings { owner: beta, enterprise: Some(e2) }));
        assert_eq!((chain.read.voters.clone(), chain.read.home), (pb.sites.to_vec(), pb.home));
        let fa: AuthzFold = w.authz(alpha).fresh_leader();
        let fb: AuthzFold = w.authz(beta).fresh_leader();
        assert!(matches!(fb.name(&name.key()), Some(RepoEntry::Live { repo: r, .. }) if r == repo));
        assert!(matches!(fa.name(&name.key()), Some(RepoEntry::Alias { repo: r, .. }) if r == repo));
        // `/repositories/{id}` renders under the owner `RepoOwner` names. Before its last step that is still the
        // source, which holds only the `Alias` by then: the id route still finds a name there (hosted, it answered
        // 404 in that window before `id_name`), and under the destination's `Live` name after.
        assert_eq!(fa.id_name(repo), Some(&name.key()));
        assert_eq!(fb.id_name(repo), Some(&name.key()));
        // `repo-gone`: neither owner's `Alias` nor `Live` reads as gone.
        assert!(fa.holds(repo) && fb.holds(repo));
        let ro: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo)))).fresh_leader();
        assert_eq!(ro.repo_owner(repo), Some(beta));
        assert!(fb.audit_cursor() > Index(0), "the cursor moved past the reservation");
        // Run again: nothing is owed, nothing is submitted.
        let n = chain.steps.len();
        advance_all(&mut w, MINUTE + 1_000);
        assert_eq!(authz_batch(&mut w, beta, &mut chain, false).unwrap().map(|r| r.steps).unwrap_or(0), 0);
        assert_eq!(chain.steps.len(), n);
    }
}

/// An org changing enterprise: the consumer gives each repository the org names `Live` the transfer `Settings` with
/// the new enterprise, and none twice.
#[test]
fn audit_finishes_an_enterprise_change_on_every_repository() {
    let mut w = World::default();
    let (org, admin, e1, e2) = (acct(0, 9, 1), acct(0, 2, 1), acct(0, 9, 5), acct(0, 9, 6));
    let put = NamesOp::PutAccount { id: admin, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(admin)), NamesCmd { cred: OPS, op: put }).unwrap();
    open_org(&mut w, org, admin, Some(e1));
    placed(&mut w, org, [0, 1, 2]);
    let mut repos = Vec::new();
    for n in ["a", "b"] {
        let create = AuthzCmd { cred: as_user(admin), op: AuthzOp::CreateRepo { name: RepoName::parse(n).unwrap() } };
        let graftyard_identity::AuthzOut::Repo { repo, .. } = w.authz_cmd(org, create).unwrap().out else { panic!() };
        repos.push(repo);
    }
    let set = AuthzOp::SetEnterprise { enterprise: Some(e2) };
    w.authz_cmd(org, AuthzCmd { cred: OPS, op: set }).unwrap();
    advance_all(&mut w, MINUTE + 1_000);
    // Both repositories share one fake chain here: each is read as its own, its `Settings` recorded by repository.
    let mut chains: std::collections::BTreeMap<RepoId, RepoRead> = repos
        .iter()
        .map(|r| {
            let life = RepoLife::Created;
            (
                *r,
                RepoRead {
                    owner: org,
                    enterprise: Some(e1),
                    voters: vec![SiteId(0)],
                    home: SiteId(0),
                    life,
                    actions_held: false,
                },
            )
        })
        .collect();
    let g = w.authz(org);
    let l = g.leader().unwrap();
    let (now, log) = (g.now, g.m(l).log()[..g.m(l).state().commit.0 as usize].to_vec());
    let mut owed = Vec::new();
    let s = audit::scan(
        Index(0),
        Index(log.len() as u64),
        now,
        2_000,
        |i| log.get(i.0 as usize - 1).cloned(),
        |_, e| owed.extend(audit::authz_owed(org, e)),
    )
    .unwrap();
    assert_eq!(owed, vec![Owed::Enterprise { org }]);
    let mut f = Finisher::new(ChainId::Authz(org), now, Index(0), s.through, owed);
    let mut settings = 0;
    loop {
        match f.want() {
            Want::Read(cs) => {
                for c in cs {
                    let fold = match c {
                        ChainId::Repo(r) => AuditRead::Repo(chains[&r].clone()),
                        c => read(&mut w, c),
                    };
                    f.read(c, fold);
                }
            }
            Want::Submit(Step::Repo(r, RepoStep::Settings { owner, enterprise })) => {
                let c = chains.get_mut(&r).unwrap();
                (c.owner, c.enterprise) = (owner, enterprise);
                settings += 1;
                f.submitted(false);
            }
            Want::Submit(s) => {
                let refused = submit(&mut w, s);
                f.submitted(refused);
            }
            Want::Done(_) => break,
            Want::Stuck(o) => panic!("stuck on {o:?}"),
        }
    }
    assert_eq!(settings, 2);
    assert!(chains.values().all(|c| c.enterprise == Some(e2)));
}

/// The `Authz` cursor: only the operator moves it, never back, in format 0x12.4, which a release reading only 0x12.3
/// refuses; a fold whose cursor never moved keeps AM1-WP2's bytes.
#[test]
fn the_authz_audit_cursor_is_operator_only_monotone_and_format_4() {
    use graftyard_identity::{AUTHZ_FORMAT, AUTHZ_FORMAT_V2, AUTHZ_FORMAT_V3, AuthzEvent};
    let mut w = World::default();
    let (o, admin) = (acct(0, 9, 1), acct(0, 2, 1));
    let put = NamesOp::PutAccount { id: admin, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(admin)), NamesCmd { cred: OPS, op: put }).unwrap();
    open_org(&mut w, o, admin, None);
    let before: AuthzFold = w.authz(o).fresh_leader();
    let cur = |through| AuthzCmd { cred: OPS, op: AuthzOp::AuditCursor { through: Index(through) } };
    assert!(matches!(
        w.authz_cmd(o, AuthzCmd { cred: as_user(admin), op: AuthzOp::AuditCursor { through: Index(5) } }),
        Err(CommitError::Refused { err: graftyard_identity::AuthzErr::Forbidden, .. })
    ));
    w.authz_cmd(o, cur(5)).unwrap();
    let n = w.authz(o).committed_events(A).len();
    w.authz_cmd(o, cur(3)).unwrap();
    assert_eq!(w.authz(o).committed_events(A).len(), n, "behind the cursor: no event");
    let f: AuthzFold = w.authz(o).fresh_leader();
    assert_eq!(f.audit_cursor(), Index(5));
    // The cursor is a trailing part: without it the blob is the previous release's; with it, it round-trips.
    let mut no_cursor = f.clone();
    no_cursor.more.more.more.cursor = Index(0);
    assert_eq!(graftyard_raft::codec::to_bytes(&no_cursor), graftyard_raft::codec::to_bytes(&before));
    assert_eq!(graftyard_raft::codec::from_bytes::<AuthzFold>(&graftyard_raft::codec::to_bytes(&f)).unwrap(), f);
    let mut old: common::Group<AuthzCmd> = common::Group::reading(
        ChainId::Authz(o),
        vec![AUTHZ_FORMAT, AUTHZ_FORMAT_V2, AUTHZ_FORMAT_V3],
        AuthzFold::new(o),
    );
    old.elect(A);
    assert!(matches!(old.commit(A, 1, cur(1)), Err(graftyard_raft::CallError::Unsupported(_))));
    let mut v = Vec::new();
    AuthzEvent::AuditCursor { through: Index(5) }.encode(&mut v);
    assert_eq!(v, [16, 0, 0, 0, 0, 0, 0, 0, 5]);
    let mut v = Vec::new();
    cur(5).encode(&mut v);
    assert_eq!(v[v.len() - 9], 29, "AuthzOp tag 29");
}

// ---- repository create and delete, from the owner's `Authz` log (format 0x12.11) ----

fn create_owner(w: &mut World, enterprise: Option<AccountId>) -> (AccountId, AccountId) {
    let (owner, admin) = (acct(0, 19, 1), acct(0, 12, 1));
    let put = NamesOp::PutAccount { id: admin, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(admin)), NamesCmd { cred: OPS, op: put }).unwrap();
    open_org(w, owner, admin, enterprise);
    (owner, admin)
}

fn commit_create(w: &mut World, owner: AccountId, admin: AccountId, name: &RepoName, init: &str) -> RepoId {
    let op = AuthzOp::CreateRepoWith { name: name.clone(), init: init.into() };
    let out = w.authz_cmd(owner, AuthzCmd { cred: as_user(admin), op }).unwrap().out;
    let graftyard_identity::AuthzOut::Repo { repo, .. } = out else { panic!("create did not return a repository") };
    repo
}

fn create_chain(owner: AccountId, life: RepoLife) -> RepoChain {
    RepoChain {
        read: RepoRead { owner, enterprise: None, voters: Vec::new(), home: SiteId(0), life, actions_held: false },
        steps: Vec::new(),
        refuse_init: false,
        repo_owner_at_init: Vec::new(),
    }
}

fn set_repo_owner(w: &mut World, repo: RepoId, owner: AccountId) {
    w.names_cmd(
        ChainId::Names(name_shard(&NameKey::Repo(repo))),
        NamesCmd { cred: OPS, op: NamesOp::RepoOwner { repo, owner } },
    )
    .unwrap();
}

fn names_log_entries(w: &mut World, repo: RepoId) -> usize {
    let g = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo))));
    let leader = g.leader().unwrap();
    g.m(leader).state().commit.0 as usize
}

/// A completed entry is covered by the cursor and a fresh batch changes no fold and performs no repository step.
fn assert_quiescent(w: &mut World, owner: AccountId, repo_id: RepoId, repo: &mut RepoChain) {
    let names_before: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo_id)))).fresh_leader();
    let authz_before: AuthzFold = w.authz(owner).fresh_leader();
    assert!(authz_before.audit_cursor() > Index(0), "the cursor passed the commit point");
    let steps_before = repo.steps.clone();
    let read_before = repo.read.clone();
    let second = authz_batch(w, owner, repo, false).unwrap().map(|r| r.steps).unwrap_or(0);
    assert_eq!(second, 0);
    assert_eq!(repo.steps, steps_before);
    assert_eq!(repo.read, read_before);
    let names_after: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo_id)))).fresh_leader();
    let authz_after: AuthzFold = w.authz(owner).fresh_leader();
    assert_eq!(names_after, names_before, "a second batch did not write Names");
    assert_eq!(authz_after, authz_before, "a second batch did not write Authz");
}

fn assert_live(w: &mut World, owner: AccountId, name: &RepoName, repo: RepoId) {
    let authz: AuthzFold = w.authz(owner).fresh_leader();
    assert!(matches!(authz.name(&name.key()), Some(RepoEntry::Live { repo: have, .. }) if have == repo));
}

/// The create edge died immediately after its atomic name-and-`RepoCreate` commit. The consumer must first commit
/// `RepoOwner`, then initialize the chain with the requested settings; within the edge's minute it does neither.
#[test]
fn audit_finishes_a_create_killed_after_its_name() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("after-name").unwrap();
    let init = r#"{"description":"the requested description","has_wiki":true}"#;
    let repo_id = commit_create(&mut w, owner, admin, &name, init);
    let mut repo = create_chain(acct(0, 19, 99), RepoLife::NoGroup);

    assert_eq!(authz_batch(&mut w, owner, &mut repo, false).unwrap(), None);
    assert!(repo.steps.is_empty());
    let names: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo_id)))).fresh_leader();
    assert_eq!(names.repo_owner(repo_id), None);

    advance_all(&mut w, MINUTE + 1_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the create is due");
    assert_eq!((report.owed, report.steps, report.refused), (1, 2, 0));
    assert_eq!(
        repo.steps,
        vec![RepoStep::Init { owner, enterprise: None, init: init.into() }],
        "the only repository step follows the committed RepoOwner"
    );
    assert_eq!(repo.repo_owner_at_init, vec![Some(owner)], "RepoOwner committed before Init was submitted");
    assert_eq!(repo.read.owner, owner);
    assert_eq!(repo.read.life, RepoLife::Created);
    let names: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo_id)))).fresh_leader();
    assert_eq!(names.repo_owner(repo_id), Some(owner));
    assert_live(&mut w, owner, &name, repo_id);
    assert_quiescent(&mut w, owner, repo_id, &mut repo);
}

/// `RepoOwner` survived the crash: it is not written a second time, and initialization starts immediately.
#[test]
fn audit_finishes_a_create_killed_after_repo_owner() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("after-owner").unwrap();
    let init = r#"{"description":"owner already committed"}"#;
    let repo_id = commit_create(&mut w, owner, admin, &name, init);
    set_repo_owner(&mut w, repo_id, owner);
    let mut repo = create_chain(owner, RepoLife::NoGroup);
    let entries_before = names_log_entries(&mut w, repo_id);

    advance_all(&mut w, MINUTE + 1_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the create is due");
    assert_eq!((report.owed, report.steps, report.refused), (1, 1, 0));
    assert_eq!(repo.steps, vec![RepoStep::Init { owner, enterprise: None, init: init.into() }]);
    assert_eq!(repo.repo_owner_at_init, vec![Some(owner)]);
    assert_eq!(names_log_entries(&mut w, repo_id), entries_before, "no second RepoOwner entry");
    assert_live(&mut w, owner, &name, repo_id);
    assert_quiescent(&mut w, owner, repo_id, &mut repo);
}

/// The README/group work survived, but `Created` did not: an open chain still owes exactly its first settings.
#[test]
fn audit_finishes_a_create_killed_after_readme() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("after-readme").unwrap();
    let init = r#"{"description":"README committed, settings did not"}"#;
    let repo_id = commit_create(&mut w, owner, admin, &name, init);
    set_repo_owner(&mut w, repo_id, owner);
    let mut repo = create_chain(owner, RepoLife::Open);
    let entries_before = names_log_entries(&mut w, repo_id);

    advance_all(&mut w, MINUTE + 1_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the create is due");
    assert_eq!((report.owed, report.steps, report.refused), (1, 1, 0));
    assert_eq!(repo.steps, vec![RepoStep::Init { owner, enterprise: None, init: init.into() }]);
    assert_eq!(repo.read.life, RepoLife::Created);
    assert_eq!(names_log_entries(&mut w, repo_id), entries_before);
    assert_live(&mut w, owner, &name, repo_id);
    assert_quiescent(&mut w, owner, repo_id, &mut repo);
}

/// Age never turns an already-created chain back into a pending create. In particular, the abort deadline is checked
/// only after the chain's life says initialization is still owed.
#[test]
fn a_finished_create_owes_nothing() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("already-created").unwrap();
    let repo_id = commit_create(&mut w, owner, admin, &name, r#"{"description":"done"}"#);
    set_repo_owner(&mut w, repo_id, owner);
    let mut repo = create_chain(owner, RepoLife::Created);

    advance_all(&mut w, 700_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the old entry is scanned");
    assert_eq!((report.owed, report.steps, report.refused), (1, 0, 0));
    assert!(repo.steps.is_empty());
    assert_eq!(repo.read.life, RepoLife::Created);
    assert_live(&mut w, owner, &name, repo_id);
    assert_quiescent(&mut w, owner, repo_id, &mut repo);
}

/// Refused initialization keeps the cursor parked until the ten-minute abort deadline. The abort releases only the
/// old repository's name: both a stale batch and a directly replayed stale abort leave a same-named replacement live.
#[test]
fn a_create_whose_init_never_commits_is_aborted_after_create_abort_after() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("never-initializes").unwrap();
    let init = r#"{"description":"the repository chain refuses this"}"#;
    let old_repo = commit_create(&mut w, owner, admin, &name, init);
    let mut repo = create_chain(owner, RepoLife::NoGroup);
    repo.refuse_init = true;

    advance_all(&mut w, MINUTE + 1_000);
    let stuck = authz_batch(&mut w, owner, &mut repo, false);
    assert!(matches!(stuck, Err(Owed::Create { repo, .. }) if repo == old_repo));
    assert!(repo.steps.is_empty(), "a refused Init changes no chain state");
    let authz: AuthzFold = w.authz(owner).fresh_leader();
    assert_eq!(authz.audit_cursor(), Index(0), "a stuck item leaves the cursor unmoved");
    assert_live(&mut w, owner, &name, old_repo);

    advance_all(&mut w, 600_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the abort is due");
    assert_eq!((report.owed, report.steps, report.refused), (1, 1, 0));
    let authz: AuthzFold = w.authz(owner).fresh_leader();
    assert_eq!(authz.name(&name.key()), None, "the old Live name was released");
    assert_quiescent(&mut w, owner, old_repo, &mut repo);

    let new_repo = commit_create(&mut w, owner, admin, &name, r#"{"description":"replacement"}"#);
    assert_ne!(new_repo, old_repo);
    assert_live(&mut w, owner, &name, new_repo);

    // Replaying the consumer's old commit point must be harmless, and so must the operator operation itself: the
    // latter assertion distinguishes an AbortCreate that checks `repo` from one that blindly clears `key`.
    let stale = AuthzOp::AbortCreate { key: name.key(), repo: old_repo };
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: stale }).unwrap();
    assert_live(&mut w, owner, &name, new_repo);
    let replay = authz_batch(&mut w, owner, &mut repo, true).unwrap().map(|r| r.steps).unwrap_or(0);
    assert_eq!(replay, 0);
    assert_live(&mut w, owner, &name, new_repo);
}

/// Abort is a consumer/operator operation, not an owner-admin operation. Both new operations use 0x12.11 and a release
/// that reads only through 0x12.4 refuses them as unsupported.
#[test]
fn abort_create_is_operator_only_and_format_11() {
    use graftyard_identity::{
        AUTHZ_FORMAT, AUTHZ_FORMAT_V2, AUTHZ_FORMAT_V3, AUTHZ_FORMAT_V4, AUTHZ_FORMAT_V11, AuthzErr,
    };
    use graftyard_raft::{CallError, Command};

    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("operator-abort").unwrap();
    let create = AuthzCmd {
        cred: as_user(admin),
        op: AuthzOp::CreateRepoWith { name: name.clone(), init: r#"{"description":"format"}"#.into() },
    };
    let repo_id = commit_create(&mut w, owner, admin, &name, r#"{"description":"format"}"#);
    let abort = AuthzCmd { cred: OPS, op: AuthzOp::AbortCreate { key: name.key(), repo: repo_id } };
    for cmd in [&create, &abort] {
        assert_eq!(cmd.format(), AUTHZ_FORMAT_V11);
        assert_eq!((cmd.format().family, cmd.format().version), (0x12, 11));
    }
    assert!(matches!(
        w.authz_cmd(owner, AuthzCmd { cred: as_user(admin), op: abort.op.clone() }),
        Err(CommitError::Refused { err: AuthzErr::Forbidden, .. })
    ));
    assert_live(&mut w, owner, &name, repo_id);

    let mut old: common::Group<AuthzCmd> = common::Group::reading(
        ChainId::Authz(owner),
        vec![AUTHZ_FORMAT, AUTHZ_FORMAT_V2, AUTHZ_FORMAT_V3, AUTHZ_FORMAT_V4],
        AuthzFold::new(owner),
    );
    old.elect(A);
    for (id, cmd) in [(91, create), (92, abort)] {
        assert!(matches!(old.commit(A, id, cmd), Err(CallError::Unsupported(_))));
    }
}

/// A follower verifies RepoCreate against the name events before it, rather than accepting an orphaned marker.
#[test]
fn a_follower_refuses_repo_create_without_its_live_name() {
    use graftyard_identity::AuthzEvent;
    use graftyard_raft::{Fold, Scratch};

    let fold = AuthzFold::new(acct(0, 19, 1));
    let event = AuthzEvent::RepoCreate {
        key: RepoName::parse("orphaned-marker").unwrap().key(),
        repo: RepoId(DbId(59)),
        init: r#"{"description":"no name committed"}"#.into(),
    };
    let error = fold.scratch().check(&event).expect_err("RepoCreate needs its matching Live name");
    assert!(error.contains("not live"), "{error}");
}

/// The log-borne settings payload is bounded. A valid JSON description can exercise both sides of the exact byte cap.
#[test]
fn create_repo_with_over_the_cap_is_bad_record() {
    use graftyard_identity::{AuthzErr, CREATE_INIT_MAX};

    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let prefix = r#"{"description":""#;
    let suffix = r#""}"#;
    let description_len = CREATE_INIT_MAX - prefix.len() - suffix.len();
    let at_cap = format!(r#"{{"description":"{}"}}"#, "d".repeat(description_len));
    assert_eq!(at_cap.len(), CREATE_INIT_MAX, "the fixture itself is at the cap");
    let over_cap = format!(r#"{{"description":"{}"}}"#, "d".repeat(description_len + 1));
    assert_eq!(over_cap.len(), CREATE_INIT_MAX + 1);

    let over = AuthzOp::CreateRepoWith { name: RepoName::parse("too-large").unwrap(), init: over_cap.into() };
    assert!(matches!(
        w.authz_cmd(owner, AuthzCmd { cred: as_user(admin), op: over }),
        Err(CommitError::Refused { err: AuthzErr::BadRecord, .. })
    ));
    let name = RepoName::parse("exactly-large-enough").unwrap();
    let repo_id = commit_create(&mut w, owner, admin, &name, &at_cap);
    assert_live(&mut w, owner, &name, repo_id);
}

// ---- forks, from the owner's `Authz` log (format 0x12.16) ----

#[test]
fn a_fork_is_finished_in_order_owner_row_network_then_chain() {
    use graftyard_identity::AuthzEvent;
    use graftyard_identity::audit::NetworkRead;
    use graftyard_identity::finish::{self, CREATE_ABORT_AFTER, NetworkStep};
    use graftyard_raft::Fold;
    use graftyard_types::NetworkId;

    let owner = acct(0, 19, 1);
    let repo = RepoId(DbId(5_001));
    let parent = RepoId(DbId(5_000));
    let network = NetworkId::of_root(parent);
    let name = RepoName::parse("ordered-fork").unwrap();
    let init = r#"{"description":"fork settings"}"#;
    let at = Timestamp(1_000);
    let now = Timestamp(2_000);
    let mut authz = AuthzFold::new(owner);
    authz.apply(&AuthzEvent::Opened { kind: AccountKind::Org, enterprise: None });
    authz.apply(&AuthzEvent::RepoName {
        key: name.key(),
        entry: Some(RepoEntry::Live { repo, epoch: graftyard_identity::NameEpoch(1) }),
    });
    let f = finish::Fork { owner, repo, name: &name, init, parent, network, at };
    let mut net = NetworkRead::default();

    assert_eq!(
        finish::fork(&f, &authz, None, &net, None, now),
        Ok(Some(Step::Names(
            ChainId::Names(name_shard(&NameKey::Repo(repo))),
            NamesCmd { cred: CredentialShard::NONE, op: NamesOp::RepoOwnerIn { repo, owner, network } },
        ))),
        "the owner row, including its network, comes first"
    );
    assert_eq!(finish::fork(&f, &authz, Some(owner), &net, None, now), Err(ChainId::Repo(repo)));
    assert_eq!(
        finish::fork(&f, &authz, Some(owner), &net, Some(RepoLife::Open), now),
        Ok(Some(Step::Network(network, NetworkStep::ForkAdded { repo, parent }))),
        "the network row comes before the repository chain is touched"
    );

    net.forks.insert(repo, parent);
    assert_eq!(
        finish::fork(&f, &authz, Some(owner), &net, Some(RepoLife::Open), now),
        Ok(Some(Step::Repo(
            repo,
            RepoStep::Fork { owner, enterprise: None, init: init.into(), name: name.clone(), network, parent },
        )))
    );
    assert_eq!(finish::fork(&f, &authz, Some(owner), &net, Some(RepoLife::Created), now), Ok(None));

    let expired = Timestamp(at.0 + CREATE_ABORT_AFTER.as_millis() as u64);
    assert_eq!(
        finish::fork(&f, &authz, Some(owner), &net, Some(RepoLife::Open), expired),
        Ok(Some(Step::Authz(
            ChainId::Authz(owner),
            Box::new(AuthzCmd { cred: CredentialShard::NONE, op: AuthzOp::AbortCreate { key: name.key(), repo } }),
        ))),
        "the create-style abort precedes either remaining follow-up after the deadline"
    );
}

#[test]
fn create_fork_needs_an_admin_and_records_its_parent_and_network() {
    use graftyard_identity::{AuthzErr, AuthzEvent, AuthzOut};
    use graftyard_raft::{Command, EntryBody};
    use graftyard_types::NetworkId;

    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let outsider = acct(0, 12, 9);
    created(&mut w, outsider, "NotAdmin");
    let name = RepoName::parse("a-new-fork").unwrap();
    let init = r#"{"description":"fork payload"}"#;
    let parent = RepoId(DbId(4_001));
    let network = NetworkId::of_root(RepoId(DbId(4_000)));
    let op = AuthzOp::CreateFork { name: name.clone(), init: init.into(), parent, network };
    let create = AuthzCmd { cred: as_user(admin), op };
    assert_eq!(create.format(), graftyard_identity::AUTHZ_FORMAT_V16);
    assert_eq!((create.format().family, create.format().version), (0x12, 16));

    assert!(matches!(
        w.authz_cmd(owner, AuthzCmd { cred: as_user(outsider), op: create.op.clone() }),
        Err(CommitError::Refused { err: AuthzErr::Forbidden, .. })
    ));
    let acked = w.authz_cmd(owner, create.clone()).unwrap();
    let repo = match &acked.out {
        AuthzOut::Repo { repo, .. } => *repo,
        other => panic!("fork returned {other:?}"),
    };
    let (at, owed) = {
        let g = w.authz(owner);
        let leader = g.leader().unwrap();
        let entry = g.m(leader).entry_at(acked.index).unwrap();
        let EntryBody::Events(events) = &entry.body else { panic!("fork committed no events") };
        match events.as_slice() {
            [
                AuthzEvent::RepoName { key, entry: Some(RepoEntry::Live { repo: live, .. }) },
                AuthzEvent::ForkCreate {
                    key: marker_key,
                    name: marker_name,
                    repo: marked,
                    init: marker_init,
                    parent: marked_parent,
                    network: marked_network,
                },
            ] => {
                assert_eq!(key, &name.key());
                assert_eq!(marker_key, &name.key());
                assert_eq!(*live, repo);
                assert_eq!(*marked, repo);
                assert_eq!(marker_name, &name);
                assert_eq!(marker_init.as_ref(), init);
                assert_eq!(*marked_parent, parent);
                assert_eq!(*marked_network, network);
            }
            other => panic!("unexpected fork events: {other:?}"),
        }
        (entry.at, audit::authz_owed(owner, entry))
    };
    assert_eq!(
        owed,
        vec![Owed::Fork { owner, key: name.key(), name: name.clone(), repo, init: init.into(), parent, network, at }]
    );

    assert!(matches!(w.authz_cmd(owner, create), Err(CommitError::Refused { err: AuthzErr::Taken, .. })));
}

/// M7-WP14: a detached fork's commit point (Authz 0x12.22) is `CreateFork`'s, `Live` and `ForkCreate` in one entry,
/// with the network the fork's own id. Its edge dies; a minute later the finisher, driven through the consumer, owes
/// the root's `RepoOwner` row (no network on it) and then `RepoStep::Detach`, and never reads or writes a network
/// chain: the harness has none, so a `ChainId::Network` read or a `NetworkStep` would fail the test.
#[test]
fn a_detached_fork_is_its_own_network_and_is_finished_without_a_network_chain() {
    use graftyard_identity::{AuthzErr, AuthzEvent, AuthzOut};
    use graftyard_raft::{Command, EntryBody};
    use graftyard_types::NetworkId;

    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let outsider = acct(0, 12, 9);
    created(&mut w, outsider, "NotAdmin");
    let name = RepoName::parse("a-detached-fork").unwrap();
    let init = r#"{"description":"detached payload"}"#;
    let parent = RepoId(DbId(4_001));
    let create = AuthzCmd {
        cred: as_user(admin),
        op: AuthzOp::CreateDetachedFork { name: name.clone(), init: init.into(), parent },
    };
    assert_eq!(create.format(), graftyard_identity::AUTHZ_FORMAT_V22);
    assert_eq!((create.format().family, create.format().version), (0x12, 22));
    assert!(matches!(
        w.authz_cmd(owner, AuthzCmd { cred: as_user(outsider), op: create.op.clone() }),
        Err(CommitError::Refused { err: AuthzErr::Forbidden, .. })
    ));
    let acked = w.authz_cmd(owner, create.clone()).unwrap();
    let AuthzOut::Repo { repo, .. } = acked.out else { panic!("fork returned {:?}", acked.out) };
    let network = NetworkId::of_root(repo);
    {
        let g = w.authz(owner);
        let entry = g.m(g.leader().unwrap()).entry_at(acked.index).unwrap();
        assert_eq!(entry.format, graftyard_identity::AUTHZ_FORMAT_V22);
        let EntryBody::Events(events) = &entry.body else { panic!("fork committed no events") };
        let live = RepoEntry::Live { repo, epoch: graftyard_identity::NameEpoch(1) };
        let marker =
            AuthzEvent::ForkCreate { key: name.key(), name: name.clone(), repo, init: init.into(), parent, network };
        assert_eq!(events.as_slice(), [AuthzEvent::RepoName { key: name.key(), entry: Some(live) }, marker]);
        let owed = audit::authz_owed(owner, entry);
        assert!(
            matches!(&owed[..], [o @ Owed::Fork { .. }] if !o.reads().iter().any(|c| matches!(c, ChainId::Network(_))))
        );
    }
    assert!(matches!(w.authz_cmd(owner, create), Err(CommitError::Refused { err: AuthzErr::Taken, .. })));

    let mut chain = create_chain(acct(0, 19, 99), RepoLife::NoGroup);
    assert_eq!(authz_batch(&mut w, owner, &mut chain, false).unwrap(), None, "nothing is due inside the minute");
    advance_all(&mut w, MINUTE + 1_000);
    let report = authz_batch(&mut w, owner, &mut chain, false).unwrap().expect("the fork is due");
    assert_eq!((report.owed, report.steps, report.refused), (1, 2, 0), "RepoOwner, then Detach");
    assert_eq!(
        chain.steps,
        vec![RepoStep::Detach { owner, enterprise: None, init: init.into(), name: name.clone(), parent }]
    );
    let names: NamesFold = w.names(ChainId::Names(name_shard(&NameKey::Repo(repo)))).fresh_leader();
    assert_eq!(names.repo_owner(repo), Some(owner));
    assert_eq!(names.repo_network(repo), None, "a root's row: the fork roots its own network");
    assert_live(&mut w, owner, &name, repo);
    assert_quiescent(&mut w, owner, repo, &mut chain);
}

/// A created repository whose delete committed only on `Authz` gets the repository tombstone with precisely the
/// retention deadline carried by the deleted name.
#[test]
fn audit_tombstones_a_delete_killed_after_its_name() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("delete-after-name").unwrap();
    let repo_id = commit_create(&mut w, owner, admin, &name, r#"{"description":"created first"}"#);
    set_repo_owner(&mut w, repo_id, owner);
    let mut repo = create_chain(owner, RepoLife::Created);
    let retain_until = Timestamp(w.authz(owner).now.0 + 3_600_000);
    let delete = AuthzOp::DeleteRepo { key: name.key(), retain_until };
    w.authz_cmd(owner, AuthzCmd { cred: as_user(admin), op: delete }).unwrap();
    let now = w.authz(owner).now;
    let authz: AuthzFold = w.authz(owner).fresh_leader();
    assert_eq!(
        graftyard_identity::finish::delete(
            owner,
            repo_id,
            Timestamp(retain_until.0 + 1),
            &authz,
            Some(owner),
            Some(RepoLife::Created),
            true,
            now,
        ),
        Ok(None),
        "a stale owed deadline cannot tombstone the name's current retention"
    );

    advance_all(&mut w, MINUTE + 1_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the delete is due");
    assert_eq!(report.steps, 1, "the Created create owes nothing; the delete owes one tombstone");
    assert_eq!(repo.steps, vec![RepoStep::Delete { retain_until }]);
    assert_eq!(repo.read.life, RepoLife::Deleted);
    let authz: AuthzFold = w.authz(owner).fresh_leader();
    assert_eq!(authz.name(&name.key()), Some(RepoEntry::Deleted { repo: repo_id, retain_until }));
    // `repo-gone`: a deleted name is no hold, so a cursor consumer may end the repository's work.
    assert!(!authz.holds(repo_id));
    assert_quiescent(&mut w, owner, repo_id, &mut repo);
}

/// F125: a delete whose tombstone is in (the edge's own, in band) still owes the repository's Actions caches and
/// artifacts while the shard or bucket holds any, as the step after the tombstone; once dropped the delete owes nothing,
/// so a second batch performs no step. An expired delete owes no drop either: the purge after `retain_until` removes
/// everything under the owner's records [inference: as it removes the chain].
#[test]
fn a_delete_drops_the_repositorys_actions_data_once() {
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, None);
    let name = RepoName::parse("delete-drops-cache").unwrap();
    let repo_id = commit_create(&mut w, owner, admin, &name, r#"{"description":"has a cache"}"#);
    set_repo_owner(&mut w, repo_id, owner);
    let mut repo = create_chain(owner, RepoLife::Created);
    repo.read.actions_held = true;
    let retain_until = Timestamp(w.authz(owner).now.0 + 3_600_000);
    let delete = AuthzOp::DeleteRepo { key: name.key(), retain_until };
    w.authz_cmd(owner, AuthzCmd { cred: as_user(admin), op: delete }).unwrap();

    advance_all(&mut w, MINUTE + 1_000);
    let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the delete is due");
    assert_eq!(repo.steps, vec![RepoStep::Delete { retain_until }, RepoStep::DropActions]);
    assert_eq!(report.steps, 2);
    assert!(!repo.read.actions_held);
    assert_quiescent(&mut w, owner, repo_id, &mut repo);

    // The edge tombstoned in band: the chain already holds `Deleted`, and only the drop is owed.
    let authz: AuthzFold = w.authz(owner).fresh_leader();
    let now = w.authz(owner).now;
    let plan = |held| {
        graftyard_identity::finish::delete(
            owner,
            repo_id,
            retain_until,
            &authz,
            Some(owner),
            Some(RepoLife::Deleted),
            held,
            now,
        )
    };
    assert_eq!(plan(true), Ok(Some(Step::Repo(repo_id, RepoStep::DropActions))));
    assert_eq!(plan(false), Ok(None));
    // Another repository's held data is not this delete's: its own name is not `Deleted`.
    let other = RepoId(graftyard_types::DbId(repo_id.0.0 + 1));
    let not_deleted = graftyard_identity::finish::delete(
        owner,
        other,
        retain_until,
        &authz,
        Some(owner),
        Some(RepoLife::Deleted),
        true,
        now,
    );
    assert_eq!(not_deleted, Ok(None));
}

/// Neither an existing tombstone nor an expired deleted name is sent back to the repository chain.
#[test]
fn a_finished_or_expired_delete_owes_nothing() {
    for expired in [false, true] {
        let mut w = World::default();
        let (owner, admin) = create_owner(&mut w, None);
        let name = RepoName::parse(if expired { "expired-delete" } else { "finished-delete" }).unwrap();
        let repo_id = commit_create(&mut w, owner, admin, &name, r#"{"description":"delete no-op"}"#);
        set_repo_owner(&mut w, repo_id, owner);
        let life = if expired { RepoLife::Created } else { RepoLife::Deleted };
        let mut repo = create_chain(owner, life);
        let retain_until = Timestamp(w.authz(owner).now.0 + if expired { MINUTE } else { 3_600_000 });
        let delete = AuthzOp::DeleteRepo { key: name.key(), retain_until };
        w.authz_cmd(owner, AuthzCmd { cred: as_user(admin), op: delete }).unwrap();

        advance_all(&mut w, if expired { 3 * MINUTE } else { MINUTE + 1_000 });
        let report = authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the old entries are scanned");
        assert_eq!(report.steps, 0, "expired={expired}");
        assert!(repo.steps.is_empty(), "expired={expired}");
        assert_eq!(repo.read.life, life);
        let authz: AuthzFold = w.authz(owner).fresh_leader();
        assert_eq!(authz.name(&name.key()), Some(RepoEntry::Deleted { repo: repo_id, retain_until }));
        assert_quiescent(&mut w, owner, repo_id, &mut repo);
    }
}

/// The settings JSON is a record of the create request, not a source of current ownership metadata. Initialization
/// reads the owner's enterprise after every intervening Authz entry has been applied.
#[test]
fn an_enterprise_change_before_the_finisher_runs_is_in_init() {
    let (old_enterprise, new_enterprise) = (acct(0, 19, 5), acct(0, 19, 6));
    let mut w = World::default();
    let (owner, admin) = create_owner(&mut w, Some(old_enterprise));
    let name = RepoName::parse("enterprise-moved").unwrap();
    let init = format!(r#"{{"description":"requested","old_enterprise":{}}}"#, old_enterprise.0.0);
    let repo_id = commit_create(&mut w, owner, admin, &name, &init);
    set_repo_owner(&mut w, repo_id, owner);
    let mut repo = create_chain(owner, RepoLife::NoGroup);
    let change = AuthzOp::SetEnterprise { enterprise: Some(new_enterprise) };
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: change }).unwrap();

    advance_all(&mut w, MINUTE + 1_000);
    authz_batch(&mut w, owner, &mut repo, false).unwrap().expect("the create is due");
    assert_eq!(repo.steps, vec![RepoStep::Init { owner, enterprise: Some(new_enterprise), init: init.into() }]);
    assert_eq!(repo.read.enterprise, Some(new_enterprise));
    assert_live(&mut w, owner, &name, repo_id);
    assert_quiescent(&mut w, owner, repo_id, &mut repo);
}

/// The audit stream: every event of a scanned `Tokens` entry is a row with its (chain, index, slot) id and no hash,
/// the consumer's own cursor event is none, and a range that owes nothing but streamed rows still moves the cursor,
/// so a new leader does not send the same rows again from an old cursor.
#[test]
fn audit_stream_rows_name_each_event_once_and_the_cursor_passes_them() {
    let mut w = World::default();
    let u = acct(0, 2, 1);
    created(&mut w, u, "alice");
    let h = [0x21; 32];
    let op = TokensOp::Store { hash: h, kind: TokenKind::Pat, account: u, scopes: ScopeSet(1), expires: None };
    w.tokens_cmd(TokensCmd { cred: as_user(u), op }).unwrap();
    // The edge finished it: the entry owes nothing.
    let add = IdentityOp::AddCredential {
        credential: CredentialRef::Token { hash: h, kind: TokenKind::Pat },
        title: "ci".into(),
    };
    w.identity_cmd(u, IdentityCmd { cred: as_user(u), op: add }).unwrap();
    let sh = shard_of_hash(&h);
    let chain = ChainId::Tokens(sh);
    let log = {
        let g = w.tokens(sh);
        let m = g.m(g.leader().unwrap());
        m.log()[..m.state().commit.0 as usize].to_vec()
    };
    let rows: Vec<_> = log.iter().flat_map(|e| audit::stream_rows(chain, e)).collect();
    let stored: Vec<_> = rows.iter().filter(|r| r.action == "Stored").collect();
    assert_eq!(stored.len(), 1, "one row for the stored PAT: {rows:?}");
    let r = stored[0];
    assert_eq!(r.id, format!("{chain}:{}:{}", r.index, r.slot));
    assert_eq!(r.fields.get("account"), Some(&serde_json::to_value(u).unwrap()));
    let text = serde_json::to_string(&rows).unwrap();
    assert!(!text.contains("hash"), "no hash reaches the stream: {text}");
    // Owed nothing, but rows were streamed: the batch still commits the cursor past them.
    let through = Index(log.len() as u64);
    assert!(
        !audit::needs_batch(Index(0), through, &[], 0),
        "without rows, nothing owed and under a stride is no batch"
    );
    assert!(audit::needs_batch(Index(0), through, &[], rows.len()));
    let mut f = Finisher::new(chain, Timestamp(u64::MAX / 2), Index(0), through, Vec::new()).streamed(rows.len());
    let Want::Submit(step) = f.want() else { panic!("the cursor step") };
    assert!(!submit(&mut w, step), "the cursor commits");
    f.submitted(false);
    assert!(matches!(f.want(), Want::Done(_)));
    let t: TokensFold = w.tokens(sh).fresh_leader();
    assert_eq!(t.audit_cursor(), through);
    // The cursor's own entry streams nothing.
    let last = {
        let g = w.tokens(sh);
        let m = g.m(g.leader().unwrap());
        m.log()[m.state().commit.0 as usize - 1].clone()
    };
    assert!(audit::stream_rows(chain, &last).is_empty(), "{:?}", audit::stream_rows(chain, &last));
}
