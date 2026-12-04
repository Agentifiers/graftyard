//! M7-WP6's account side of an import on real members: `AuthzOp::Legacy` (format 0x12.20) writes the importing owner's
//! `legacy_id` rows for accounts, teams, and repositories, and `IdentityOp::ImportGpg` (0x14.8) an imported GPG key.
//! Both are the operator's only, a re-send writes nothing, and a fold that never held a row keeps its bytes.

mod common;

use common::world::{FreshLeader, OPS, World};
use common::{A, B, C, acct};
use graftyard_identity::legacy::{LegacyKind, LegacyRow, LegacyRows};
use graftyard_identity::{
    AUTHZ_FORMAT_V20, AccountKind, AuthzCmd, AuthzErr, AuthzEvent, AuthzOp, AuthzOut, IDENTITY_FORMAT_V8, IdBlock,
    IdentityCmd, IdentityErr, IdentityOp, Login, ManifestRows, NameKey, NamesCmd, NamesOp, NamesOut, OrgRole, RepoName,
    RepoPermission, UserId, account_shard,
};
use graftyard_raft::{CommitError, codec};
use graftyard_types::{AccountId, ChainId, CredentialShard, DbId, Timestamp};

const MONA: &str = include_str!("fixtures/gpg-mona.asc");

fn refused<O: std::fmt::Debug, E: std::fmt::Debug>(r: Result<graftyard_raft::Acked<O>, CommitError<E>>) -> E {
    match r {
        Err(CommitError::Refused { err, .. }) => err,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn row(kind: LegacyKind, url: &str, id: i64) -> LegacyRow {
    LegacyRow { kind, url: url.into(), id: DbId(id) }
}

fn legacy(w: &mut World, owner: AccountId, cred: CredentialShard, rows: Vec<LegacyRow>) -> Result<(), AuthzErr> {
    w.authz_cmd(owner, AuthzCmd { cred, op: AuthzOp::Legacy { rows } }).map(|_| ()).map_err(|e| match e {
        CommitError::Refused { err, .. } => err,
        e => panic!("{e:?}"),
    })
}

#[test]
fn an_import_s_legacy_rows_land_on_every_member_once_and_only_from_the_operator() {
    let mut w = World::default();
    let org = acct(0, 9, 1);
    w.authz_cmd(org, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::Org, enterprise: None } }).unwrap();
    let g = w.authz(org);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 61).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
    let AuthzOut::Team(team) =
        w.authz_cmd(org, AuthzCmd { cred: OPS, op: AuthzOp::CreateTeam { name: "core".into() } }).unwrap().out
    else {
        panic!("a team")
    };
    let create = AuthzOp::CreateRepo { name: RepoName::parse("tool").unwrap() };
    let AuthzOut::Repo { repo, .. } = w.authz_cmd(org, AuthzCmd { cred: OPS, op: create }).unwrap().out else {
        panic!("a repository")
    };
    let cmd = AuthzCmd { cred: OPS, op: AuthzOp::Legacy { rows: vec![] } };
    assert_eq!(graftyard_raft::Command::format(&cmd), AUTHZ_FORMAT_V20);

    let alice = acct(0, 3, 4);
    let rows = vec![
        row(LegacyKind::Account, "https://ghes.example.com/alice", alice.0.0),
        row(LegacyKind::Account, "https://ghes.example.com/octo", org.0.0),
        row(LegacyKind::Team, "https://ghes.example.com/orgs/octo/teams/core", team.0.0),
        row(LegacyKind::Repo, "https://ghes.example.com/octo/tool", repo.0.0),
    ];
    // Only the operator: an org member, even its admin, may not write the import's map.
    let put = NamesOp::PutAccount { id: alice, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(alice)), NamesCmd { cred: OPS, op: put }).unwrap();
    let make_admin = AuthzOp::SetMember { user: UserId(alice), role: Some(OrgRole::Admin) };
    w.authz_cmd(org, AuthzCmd { cred: OPS, op: make_admin }).unwrap();
    let admin = CredentialShard { account: Some(alice), key: None };
    assert_eq!(legacy(&mut w, org, admin, rows.clone()), Err(AuthzErr::Forbidden));
    legacy(&mut w, org, OPS, rows.clone()).unwrap();
    let g = w.authz(org);
    let folds: Vec<_> = [A, B, C].iter().map(|s| g.m(*s).group_fold().fold.clone()).collect();
    assert!(folds.iter().all(|f| f.legacy() == folds[0].legacy()), "members disagree on the legacy rows");
    let f = &folds[0];
    assert_eq!(f.legacy().get(LegacyKind::Account, "https://ghes.example.com/alice"), Some(alice.0));
    assert_eq!(f.legacy().get(LegacyKind::Team, "https://ghes.example.com/orgs/octo/teams/core"), Some(team.0));
    assert_eq!(f.legacy().get(LegacyKind::Repo, "https://ghes.example.com/octo/tool"), Some(repo.0));
    // The same URL under another kind is another row.
    assert_eq!(f.legacy().get(LegacyKind::Repo, "https://ghes.example.com/alice"), None);

    // A re-sent command writes nothing; a row mapped to another id is refused, and so is the whole command.
    let before = w.authz(org).committed_events(A).len();
    legacy(&mut w, org, OPS, rows.clone()).unwrap();
    assert_eq!(w.authz(org).committed_events(A).len(), before, "a re-send wrote events");
    let moved = vec![
        row(LegacyKind::Account, "https://ghes.example.com/bob", 77),
        row(LegacyKind::Account, "https://ghes.example.com/alice", 78),
    ];
    assert_eq!(legacy(&mut w, org, OPS, moved), Err(AuthzErr::Taken));
    let twice = vec![
        row(LegacyKind::Account, "https://ghes.example.com/carol", 79),
        row(LegacyKind::Account, "https://ghes.example.com/carol", 80),
    ];
    assert_eq!(legacy(&mut w, org, OPS, twice), Err(AuthzErr::Taken), "two ids for one URL in a command");
    assert_eq!(w.authz(org).fresh_leader().legacy().get(LegacyKind::Account, "https://ghes.example.com/bob"), None);
    // A team or repository row names one this chain has; a row is a web URL and a positive id.
    let bad = |k, u: &str, id| vec![row(k, u, id)];
    let nope = "https://ghes.example.com/orgs/octo/teams/nope";
    assert_eq!(legacy(&mut w, org, OPS, bad(LegacyKind::Team, nope, 999)), Err(AuthzErr::NoTeam));
    let other = "https://ghes.example.com/octo/other";
    assert_eq!(legacy(&mut w, org, OPS, bad(LegacyKind::Repo, other, 999)), Err(AuthzErr::NoRepo));
    assert_eq!(legacy(&mut w, org, OPS, bad(LegacyKind::Account, "octo", 5)), Err(AuthzErr::BadRecord));
    let zero = "https://ghes.example.com/zero";
    assert_eq!(legacy(&mut w, org, OPS, bad(LegacyKind::Account, zero, 0)), Err(AuthzErr::BadRecord));

    // A follower refuses an entry that maps a URL a second time.
    let mut s = graftyard_raft::Fold::scratch(f);
    let again = AuthzEvent::Legacy(row(LegacyKind::Account, "https://ghes.example.com/alice", 78));
    assert!(graftyard_raft::Scratch::check(&s, &again).is_err());
    let fresh = AuthzEvent::Legacy(row(LegacyKind::Account, "https://ghes.example.com/dave", 81));
    assert!(graftyard_raft::Scratch::check(&s, &fresh).is_ok());
    graftyard_raft::Scratch::apply(&mut s, &fresh);
}

/// An imported team: one entry creates it with its members, grants, and `legacy_id` row; a re-send adds only what it
/// lacks and never a second team; a user who is not an org member is left out, and grants name repositories the org
/// names `Live`.
#[test]
fn an_imported_team_is_one_entry_and_a_re_send_never_makes_a_second() {
    let mut w = World::default();
    let org = acct(0, 9, 1);
    w.authz_cmd(org, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::Org, enterprise: None } }).unwrap();
    let g = w.authz(org);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 62).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
    let repo_of = |w: &mut World, name: &str| {
        let op = AuthzOp::CreateRepo { name: RepoName::parse(name).unwrap() };
        let AuthzOut::Repo { repo, .. } = w.authz_cmd(org, AuthzCmd { cred: OPS, op }).unwrap().out else { panic!() };
        repo
    };
    let (tool, docs) = (repo_of(&mut w, "tool"), repo_of(&mut w, "docs"));
    let (alice, bob) = (UserId(acct(0, 3, 4)), UserId(acct(0, 3, 5)));
    for u in [alice, bob] {
        w.authz_cmd(org, AuthzCmd { cred: OPS, op: AuthzOp::SetMember { user: u, role: Some(OrgRole::Member) } })
            .unwrap();
    }
    let url = "https://ghes.example.com/orgs/octo/teams/core";
    let import = |members: Vec<UserId>, grants: Vec<(graftyard_types::RepoId, RepoPermission)>| AuthzCmd {
        cred: OPS,
        op: AuthzOp::ImportTeam { url: url.into(), name: "core".into(), members, grants },
    };
    let out = |r: graftyard_raft::Acked<AuthzOut>| match r.out {
        AuthzOut::Team(t) => t,
        o => panic!("{o:?}"),
    };
    let stranger = UserId(acct(0, 3, 9));
    let gone = graftyard_types::RepoId(DbId(999));
    assert_eq!(refused(w.authz_cmd(org, import(vec![alice], vec![(gone, RepoPermission::Read)]))), AuthzErr::NoRepo);
    let t = out(w.authz_cmd(org, import(vec![alice, stranger], vec![(tool, RepoPermission::Write)])).unwrap());
    let n = w.authz(org).committed_events(A).len();
    assert_eq!(out(w.authz_cmd(org, import(vec![alice], vec![(tool, RepoPermission::Write)])).unwrap()), t);
    assert_eq!(w.authz(org).committed_events(A).len(), n, "a re-send wrote events");
    // A later repository's import of the same team adds its member and grant to the one team.
    assert_eq!(out(w.authz_cmd(org, import(vec![alice, bob], vec![(docs, RepoPermission::Read)])).unwrap()), t);
    let f = w.authz(org).fresh_leader();
    let teams = &graftyard_identity::AuthzRead::org(&f).teams;
    assert_eq!(teams.len(), 1, "one team");
    assert_eq!(teams[&t].members.iter().copied().collect::<Vec<_>>(), [alice, bob]);
    let grants = &graftyard_identity::AuthzRead::org(&f).team_grants;
    assert_eq!(grants.get(&(tool, t)), Some(&RepoPermission::Write));
    assert_eq!(grants.get(&(docs, t)), Some(&RepoPermission::Read));
    assert_eq!(f.legacy().get(LegacyKind::Team, url), Some(t.0));
    // A user account has no teams.
    let user = acct(0, 9, 2);
    w.authz_cmd(user, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: AccountKind::User, enterprise: None } }).unwrap();
    assert_eq!(refused(w.authz_cmd(user, import(vec![], vec![]))), AuthzErr::NotAnOrg);
}

/// A fold with no `legacy_id` row keeps 0x12.21's bytes: `ManifestRows` serializes as its codes alone until a row is
/// written, and a fold with one reads back whole.
#[test]
fn manifest_rows_without_a_legacy_row_keep_their_bytes() {
    let mut codes = std::collections::BTreeMap::new();
    codes.insert(
        [3; 32],
        graftyard_identity::ManifestCode {
            app: graftyard_identity::AppId(DbId(5)),
            expires: Timestamp(9),
            url: graftyard_identity::Url("https://x.example".into()),
            description: None,
        },
    );
    let plain = ManifestRows { codes: codes.clone(), more: LegacyRows::default() };
    assert_eq!(codec::to_bytes(&plain), codec::to_bytes(&(codes.clone(),)));
    let mut with = plain.clone();
    with.more.ids.insert((LegacyKind::Team, "https://h/orgs/o/teams/t".into()), DbId(4));
    assert_ne!(codec::to_bytes(&with), codec::to_bytes(&plain));
    assert_eq!(codec::from_bytes::<ManifestRows>(&codec::to_bytes(&with)).unwrap(), with);
    assert_eq!(codec::from_bytes::<ManifestRows>(&codec::to_bytes(&plain)).unwrap(), plain);
}

#[test]
fn an_imported_gpg_key_is_the_operator_s_and_a_re_send_writes_nothing() {
    let mut w = World::default();
    let login = Login::parse("mona").unwrap();
    let claim = NamesOp::ClaimLogin { login: login.clone(), kind: AccountKind::User, account: None };
    let NamesOut::Account(a) = w.names_on(NameKey::Login(login.key()), claim).unwrap().out else { panic!() };
    for s in graftyard_identity::edge::after_signup(a, &login, AccountKind::User, Timestamp(1), &common::record()) {
        w.step(s);
    }
    let op = || IdentityOp::ImportGpg { name: "imported".into(), armored: MONA.into() };
    assert_eq!(graftyard_raft::Command::format(&IdentityCmd { cred: OPS, op: op() }), IDENTITY_FORMAT_V8);
    // The account itself uses `Gpg`; the import is the operator's.
    let own = CredentialShard { account: Some(a), key: None };
    assert_eq!(refused(w.identity_cmd(a, IdentityCmd { cred: own, op: op() })), IdentityErr::Forbidden);
    let bad = IdentityOp::ImportGpg { name: "x".into(), armored: "not a key".into() };
    assert_eq!(refused(w.identity_cmd(a, IdentityCmd { cred: OPS, op: bad })), IdentityErr::BadGpgKey);
    w.identity_cmd(a, IdentityCmd { cred: OPS, op: op() }).unwrap();
    let n = w.identity(a).committed_events(A).len();
    w.identity_cmd(a, IdentityCmd { cred: OPS, op: op() }).unwrap();
    assert_eq!(w.identity(a).committed_events(A).len(), n, "a re-send wrote events");
    let f = w.identity(a).fresh_leader();
    assert_eq!(&*f.gpg().keys[&0x67963F9E586A0DDA].armored, MONA);
}
