//! BF-85's identity half on real `graftyard_raft::Member`s (`build/BUILD-PLAN.md`, M7-WP13): a site admin deletes and
//! undeletes an org, a user and a repository on day 1 and on day 89, an undelete on day 91 is refused, the owner's own
//! admin and a stranger are refused, each event names the admin, and the finisher suspends and restores the account's
//! row. Every dependency is read through `fresh` on its own group, as the leader's host does once per entry.

mod common;

use common::world::{FreshLeader, OPS, World};
use common::{A, acct};
use graftyard_identity::audit::{self, AuditRead, Owed};
use graftyard_identity::finish::{RepoLife, RepoStep, Step};
use graftyard_identity::{
    AccountCapture, AccountKind, AuthzCmd, AuthzErr, AuthzEvent, AuthzFold, AuthzOp, AuthzOut, AuthzRead, IdBlock,
    IdentityCmd, IdentityErr, IdentityFold, IdentityOp, Login, NameKey, NamesCmd, NamesFold, NamesOp, NamesRead,
    OrgRole, RETAIN_DELETED_MS, RepoEntry, RepoName, UserId, account_shard, install_account, name_shard,
};
use graftyard_raft::{CommitError, EntryBody};
use graftyard_types::{AccountId, ChainId, CredentialShard, Timestamp};

const DAY: u64 = 86_400_000;

fn as_user(u: AccountId) -> CredentialShard {
    CredentialShard { account: Some(u), key: None }
}

fn refused<O: std::fmt::Debug, E: std::fmt::Debug>(r: Result<graftyard_raft::Acked<O>, CommitError<E>>) -> E {
    match r {
        Err(CommitError::Refused { err, .. }) => err,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn account(w: &mut World, u: AccountId) {
    let op = NamesOp::PutAccount { id: u, suspended: false, sessions_not_before: Timestamp(0) };
    w.names_cmd(ChainId::Names(account_shard(u)), NamesCmd { cred: OPS, op }).unwrap();
}

fn open(w: &mut World, owner: AccountId, kind: AccountKind, admin: AccountId) {
    w.authz_cmd(owner, AuthzCmd { cred: OPS, op: AuthzOp::Open { kind, enterprise: None } }).unwrap();
    let g = w.authz(owner);
    let l = g.leader().unwrap();
    g.id_block(l, IdBlock::whole(0, 40 + owner.0.0 as u32 % 50).unwrap()).unwrap();
    g.settle(&mut |c| panic!("{c}"));
    if kind == AccountKind::Org {
        let op = AuthzOp::SetMember { user: UserId(admin), role: Some(OrgRole::Admin) };
        w.authz_cmd(owner, AuthzCmd { cred: OPS, op }).unwrap();
    }
    account(w, admin);
}

/// Every group's clock moves `ms`, and each re-elects if its leader's lease lapsed.
fn advance(w: &mut World, ms: u64) {
    fn tick<C: graftyard_raft::Command>(g: &mut common::Group<C>, ms: u64) {
        g.advance(ms);
        g.deliver_all();
        if g.leader().is_none() {
            g.elect(A);
        }
    }
    w.names.values_mut().for_each(|g| tick(g, ms));
    w.tokens.values_mut().for_each(|g| tick(g, ms));
    w.authz.values_mut().for_each(|g| tick(g, ms));
}

struct Install {
    w: World,
    /// An admin of the install's own org: a site admin.
    site: AccountId,
    /// An org, its own admin, and a user account.
    org: AccountId,
    org_admin: AccountId,
    user: AccountId,
}

fn install() -> Install {
    let mut w = World::default();
    let (site, org, org_admin, user) = (acct(0, 2, 1), acct(0, 19, 1), acct(0, 12, 1), acct(0, 12, 2));
    open(&mut w, install_account(), AccountKind::Org, site);
    open(&mut w, org, AccountKind::Org, org_admin);
    open(&mut w, user, AccountKind::User, user);
    Install { w, site, org, org_admin, user }
}

fn delete(w: &mut World, who: AccountId, owner: AccountId, days: u64) -> Result<(), AuthzErr> {
    let retain_until = Timestamp(w.authz(owner).now.0 + days * DAY);
    let op = AuthzOp::DeleteAccount { retain_until, suspended: false, reason: "spam account, INC-77".into() };
    w.authz_cmd(owner, AuthzCmd { cred: as_user(who), op }).map(|_| ()).map_err(|e| match e {
        CommitError::Refused { err, .. } => err,
        other => panic!("{other:?}"),
    })
}

fn undelete(w: &mut World, who: AccountId, owner: AccountId) -> Result<(), AuthzErr> {
    let op = AuthzOp::UndeleteAccount { reason: "appeal granted".into() };
    w.authz_cmd(owner, AuthzCmd { cred: as_user(who), op }).map(|_| ()).map_err(|e| match e {
        CommitError::Refused { err, .. } => err,
        other => panic!("{other:?}"),
    })
}

/// The events of `owner`'s committed log, in order.
fn events(w: &mut World, owner: AccountId) -> Vec<AuthzEvent> {
    let g = w.authz(owner);
    let m = g.m(g.leader().unwrap());
    let commit = m.state().commit.0 as usize;
    m.log()[..commit]
        .iter()
        .flat_map(|e| match &e.body {
            EntryBody::Events(evs) => evs.clone(),
            _ => Vec::new(),
        })
        .collect()
}

/// BF-85: an org and a user, each deleted and undeleted on day 1 and on day 89 by a site admin; on day 91 the undelete
/// is refused. Only a site admin deletes or undeletes; the org's own admin, a stranger and the operator are refused,
/// and the install's own account is never deleted. Each event names the admin and the reason.
#[test]
fn a_site_admin_deletes_and_undeletes_an_account_within_ninety_days_and_no_one_else_does() {
    let Install { mut w, site, org, org_admin, user } = install();
    let stranger = acct(0, 12, 9);
    account(&mut w, stranger);
    // Only a site admin.
    assert_eq!(delete(&mut w, org_admin, org, 90), Err(AuthzErr::Forbidden), "the org's own admin");
    assert_eq!(delete(&mut w, stranger, org, 90), Err(AuthzErr::Forbidden), "a stranger");
    let ops = AuthzOp::DeleteAccount { retain_until: Timestamp(1), suspended: false, reason: "x".into() };
    assert_eq!(refused(w.authz_cmd(org, AuthzCmd { cred: OPS, op: ops })), AuthzErr::Forbidden, "the operator");
    assert_eq!(delete(&mut w, site, install_account(), 90), Err(AuthzErr::Forbidden), "the install itself");
    assert_eq!(delete(&mut w, site, org, 91), Err(AuthzErr::BadRecord), "past 90 days");
    let empty = AuthzOp::DeleteAccount {
        retain_until: Timestamp(w.authz(org).now.0 + DAY),
        suspended: false,
        reason: "  ".into(),
    };
    assert_eq!(refused(w.authz_cmd(org, AuthzCmd { cred: as_user(site), op: empty })), AuthzErr::BadRecord);
    assert_eq!(undelete(&mut w, site, org), Err(AuthzErr::NotDeleted));

    for owner in [org, user] {
        // Day 1.
        delete(&mut w, site, owner, 90).unwrap();
        assert_eq!(delete(&mut w, site, owner, 90), Err(AuthzErr::AlreadyDeleted));
        advance(&mut w, DAY);
        undelete(&mut w, site, owner).unwrap();
        // Day 89.
        delete(&mut w, site, owner, 90).unwrap();
        advance(&mut w, 89 * DAY);
        assert_eq!(undelete(&mut w, org_admin, owner), Err(AuthzErr::Forbidden), "only a site admin undeletes");
        undelete(&mut w, site, owner).unwrap();
        let f: AuthzFold = w.authz(owner).fresh_leader();
        assert!(f.tombstone().is_none(), "undeleted on day 89");
        // Day 91.
        delete(&mut w, site, owner, 90).unwrap();
        advance(&mut w, 91 * DAY);
        let retain_until = w.authz(owner).fresh_leader().tombstone().unwrap().retain_until;
        assert_eq!(undelete(&mut w, site, owner), Err(AuthzErr::RetentionEnded { retain_until }), "day 91");
        let evs = events(&mut w, owner);
        let named = |ev: &AuthzEvent| match ev {
            AuthzEvent::Deleted { actor, reason, .. } | AuthzEvent::Undeleted { actor, reason, .. } => {
                assert!(!reason.is_empty());
                Some(*actor)
            }
            _ => None,
        };
        let admins: Vec<AccountId> = evs.iter().filter_map(named).collect();
        assert_eq!(admins, vec![site; 5], "three deletes and two undeletes, each naming the site admin");
    }
}

/// A deleted org takes no command from its own admins and resolves no repository until a site admin undeletes it;
/// then both come back as they were.
#[test]
fn a_deleted_account_hides_its_repositories_and_refuses_its_own_admins() {
    let Install { mut w, site, org, org_admin, .. } = install();
    let name = RepoName::parse("kept").unwrap();
    let create = AuthzOp::CreateRepo { name: name.clone() };
    let AuthzOut::Repo { repo, .. } = w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op: create }).unwrap().out
    else {
        panic!("a repository")
    };
    delete(&mut w, site, org, 90).unwrap();
    let f: AuthzFold = w.authz(org).fresh_leader();
    assert_eq!(f.resolve(&name.key()), None, "hidden while deleted");
    let member = AuthzOp::SetMember { user: UserId(acct(0, 12, 5)), role: Some(OrgRole::Member) };
    assert_eq!(
        refused(w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op: member.clone() })),
        AuthzErr::Forbidden
    );
    undelete(&mut w, site, org).unwrap();
    let f: AuthzFold = w.authz(org).fresh_leader();
    assert_eq!(f.resolve(&name.key()), Some((repo, true)), "back with its repository");
    w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op: member }).unwrap();
}

/// BF-85's repository half on the owner's chain: the owner's admin deletes a repository; a site admin undeletes it on
/// day 89, its name `Live` again at a new epoch, with `Undeleted { repo }` naming the admin; the owner's admin cannot
/// undelete, and a second delete's undelete on day 91 is refused.
#[test]
fn a_site_admin_undeletes_a_repository_before_its_retain_until() {
    let Install { mut w, site, org, org_admin, .. } = install();
    let name = RepoName::parse("gone").unwrap();
    let create = AuthzOp::CreateRepo { name: name.clone() };
    let AuthzOut::Repo { repo, epoch } =
        w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op: create }).unwrap().out
    else {
        panic!("a repository")
    };
    let del = |w: &mut World| {
        let retain_until = Timestamp(w.authz(org).now.0 + RETAIN_DELETED_MS);
        let op = AuthzOp::DeleteRepo { key: name.key(), retain_until };
        w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op }).unwrap();
    };
    let undel = |who| AuthzCmd {
        cred: as_user(who),
        op: AuthzOp::UndeleteRepo { key: name.key(), repo, reason: "deleted by mistake".into() },
    };
    assert_eq!(refused(w.authz_cmd(org, undel(site))), AuthzErr::NotDeleted, "not deleted yet");
    del(&mut w);
    advance(&mut w, 89 * DAY);
    assert_eq!(refused(w.authz_cmd(org, undel(org_admin))), AuthzErr::Forbidden, "the owner's admin");
    let out = w.authz_cmd(org, undel(site)).unwrap().out;
    let AuthzOut::Repo { repo: back, epoch: again } = out else { panic!("{out:?}") };
    assert_eq!(back, repo);
    assert!(again > epoch, "a new epoch, so a stale token for the old name never matches");
    let f: AuthzFold = w.authz(org).fresh_leader();
    assert_eq!(f.resolve(&name.key()), Some((repo, true)));
    assert!(
        events(&mut w, org)
            .iter()
            .any(|e| matches!(e, AuthzEvent::Undeleted { actor, repo: Some(r), .. } if *actor == site && *r == repo))
    );
    // The finisher owes the chain's own undelete, naming the admin.
    let owed = Owed::Undelete { owner: org, repo, admin: site, reason: "deleted by mistake".into() };
    w.names_cmd(
        ChainId::Names(name_shard(&NameKey::Repo(repo))),
        NamesCmd { cred: OPS, op: NamesOp::RepoOwner { repo, owner: org } },
    )
    .unwrap();
    let authz = AuditRead::Authz(f);
    let names = AuditRead::Names(w.names_fold(NameKey::Repo(repo)));
    let chain = AuditRead::Repo(audit::RepoRead {
        owner: org,
        enterprise: None,
        voters: Vec::new(),
        home: A,
        life: RepoLife::Deleted,
        actions_held: false,
    });
    let read = |c: ChainId| match c {
        ChainId::Authz(_) => Some(&authz),
        ChainId::Names(_) => Some(&names),
        ChainId::Repo(_) => Some(&chain),
        _ => None,
    };
    let step = audit::plan(&owed, w.authz(org).now, read).unwrap();
    assert_eq!(step, Some(Step::Repo(repo, RepoStep::Undelete { admin: site, reason: "deleted by mistake".into() })));
    // Day 91 after a second delete.
    del(&mut w);
    advance(&mut w, 91 * DAY);
    assert!(matches!(refused(w.authz_cmd(org, undel(site))), AuthzErr::RetentionEnded { .. }));
}

/// The finisher suspends a deleted account's `Account` row and puts back the value it had once it is undeleted.
#[test]
fn the_finisher_suspends_a_deleted_account_and_restores_it() {
    let Install { mut w, site, user, .. } = install();
    let suspended = |w: &mut World| {
        let f: NamesFold = w.names(ChainId::Names(account_shard(user))).fresh_leader();
        f.account(user).unwrap().suspended
    };
    let run = |w: &mut World, owed: Owed| {
        let authz = AuditRead::Authz(w.authz(user).fresh_leader());
        let home = AuditRead::Names(w.names(ChainId::Names(account_shard(user))).fresh_leader());
        let read = |c: ChainId| match c {
            ChainId::Authz(_) => Some(&authz),
            ChainId::Names(_) => Some(&home),
            _ => None,
        };
        audit::plan(&owed, Timestamp(0), read).unwrap()
    };
    delete(&mut w, site, user, 90).unwrap();
    let on = Owed::Account { account: user, suspended: true, deleted: true };
    let step = run(&mut w, on.clone()).expect("the row is owed");
    w.step(step);
    assert!(suspended(&mut w));
    assert_eq!(run(&mut w, on.clone()), None, "done once");
    undelete(&mut w, site, user).unwrap();
    assert_eq!(run(&mut w, on), None, "a stale delete no longer owes a suspension");
    let off = Owed::Account { account: user, suspended: false, deleted: false };
    let step = run(&mut w, off).expect("the row is owed back");
    w.step(step);
    assert!(!suspended(&mut w));
}

/// F237, both directions: while a user is deleted its own token is no caller on reads either, and its login shows no
/// profile; its undelete brings both back. The edge commits `put_account` in band after the delete and the undelete
/// (`workers/edge/src/admin.rs`, `put_suspended`), and `authenticate` reads the row with the token (`account_acts`),
/// as `GET /users/{login}` reads the fold (`account_shown`). A suspension the user had before its delete stays.
#[test]
fn a_deleted_users_token_and_profile_go_and_come_back_with_it() {
    use graftyard_identity::edge::{account_acts, account_shown};
    use graftyard_identity::finish::put_account;
    let Install { mut w, site, user, .. } = install();
    let home = ChainId::Names(account_shard(user));
    let row = |w: &mut World| w.names(home).fresh_leader().account(user);
    let shown = |w: &mut World| account_shown(&w.authz(user).fresh_leader());
    assert!(account_acts(row(&mut w).as_ref()) && shown(&mut w), "a live user reads and shows");

    delete(&mut w, site, user, 90).unwrap();
    assert!(!shown(&mut w), "a deleted login resolves to nothing at once");
    let step = put_account(user, row(&mut w), true).expect("the delete suspends the row");
    w.step(step);
    assert!(!account_acts(row(&mut w).as_ref()), "a deleted user's token reads nothing");
    assert_eq!(put_account(user, row(&mut w), true), None, "and once is enough");

    undelete(&mut w, site, user).unwrap();
    assert!(shown(&mut w), "the undelete shows the profile again");
    let step = put_account(user, row(&mut w), false).expect("the undelete restores the row");
    w.step(step);
    assert!(account_acts(row(&mut w).as_ref()), "its token reads again");

    // A user an operator had suspended before the delete is suspended again after its undelete: the tombstone kept it.
    let op = NamesOp::PutAccount { id: user, suspended: true, sessions_not_before: Timestamp(0) };
    w.names_cmd(home, NamesCmd { cred: OPS, op }).unwrap();
    let retain_until = Timestamp(w.authz(user).now.0 + 90 * DAY);
    let op = AuthzOp::DeleteAccount { retain_until, suspended: true, reason: "INC-78".into() };
    w.authz_cmd(user, AuthzCmd { cred: as_user(site), op }).unwrap();
    let kept = AuthzRead::tombstone(&w.authz(user).fresh_leader()).map(|t| t.suspended);
    undelete(&mut w, site, user).unwrap();
    assert_eq!(kept, Some(true));
    assert_eq!(put_account(user, row(&mut w), kept.unwrap()), None, "still suspended: nothing to restore");
    assert!(!account_acts(row(&mut w).as_ref()));
}

/// AGENTS.md, Conventions: the rules 0x12.18 adds to a follower's `check` run on committed history. Every entry each
/// group committed, a history with every earlier kind of org command and the deletes and undeletes above, passes a
/// fresh follower's `verify` in order. The refusals bind only `Deleted` and `Undeleted` (tags 11 and 12, which no entry
/// before 0x12.18 holds) and a tombstoned account's commands in `decide`, so no committed entry can break them and they
/// need no activation point.
#[test]
fn committed_history_verifies_on_a_fresh_follower() {
    let Install { mut w, site, org, org_admin, .. } = install();
    for n in ["a", "b"] {
        let op = AuthzOp::CreateRepo { name: RepoName::parse(n).unwrap() };
        w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op }).unwrap();
    }
    let retain_until = Timestamp(w.authz(org).now.0 + RETAIN_DELETED_MS);
    let op = AuthzOp::DeleteRepo { key: RepoName::parse("a").unwrap().key(), retain_until };
    w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op }).unwrap();
    let AuthzOut::Repo { repo, .. } = w
        .authz_cmd(
            org,
            AuthzCmd { cred: as_user(org_admin), op: AuthzOp::CreateRepo { name: RepoName::parse("c").unwrap() } },
        )
        .unwrap()
        .out
    else {
        panic!()
    };
    let op = AuthzOp::DeleteRepo { key: RepoName::parse("c").unwrap().key(), retain_until };
    w.authz_cmd(org, AuthzCmd { cred: as_user(org_admin), op }).unwrap();
    let op = AuthzOp::UndeleteRepo { key: RepoName::parse("c").unwrap().key(), repo, reason: "r".into() };
    w.authz_cmd(org, AuthzCmd { cred: as_user(site), op }).unwrap();
    delete(&mut w, site, org, 90).unwrap();
    undelete(&mut w, site, org).unwrap();
    delete(&mut w, site, org, 30).unwrap();
    let mut checked = 0;
    for owner in [install_account(), org] {
        let g = w.authz(owner);
        let m = g.m(g.leader().unwrap());
        let reads = g.reads.clone();
        let mut fold = graftyard_raft::GroupFold::new(AuthzFold::new(owner));
        assert_eq!(m.log_base().index.0, 0, "the whole log is in memory");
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
            graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("{owner:?} entry {:?}: {r:?}", e.index));
            fold.apply(e);
            checked += 1;
        }
        // And the fold a fresh follower reaches is the leader's.
        let leader: AuthzFold = w.authz(owner).fresh_leader();
        assert_eq!(leader.tombstone().is_some(), owner == org);
        assert_eq!(leader.name(&RepoName::parse("a").unwrap().key()).is_some(), owner == org);
    }
    assert!(checked > 10);
    let f: AuthzFold = w.authz(org).fresh_leader();
    assert!(matches!(f.name(&RepoName::parse("c").unwrap().key()), Some(RepoEntry::Live { .. })));
}

fn audit(w: &mut World, who: AccountId, admin: AccountId, on: AccountId, action: &str) -> Result<(), IdentityErr> {
    let op =
        IdentityOp::AdminAudit { admin, admin_login: "root".into(), action: action.into(), reason: "INC-77".into() };
    match w.identity_cmd(on, IdentityCmd { cred: as_user(who), op }) {
        Ok(_) => Ok(()),
        r => Err(refused(r)),
    }
}

/// M7-WP13's `AdminAudit` (format 0x14.9, DECISIONS "`admin-audit`"): a site admin's line lands on another account's
/// audit log under the admin's own credential and names the admin; an org's own admin, a plain member of the install's
/// org, a credential that is not the named admin's, and an empty action are refused. Every entry of the chain then verifies on a fresh follower, the
/// refusals included in the replay as nothing: they never committed, and no entry before 0x14.9 holds the op.
#[test]
fn a_site_admin_audits_another_account_and_the_chain_replays() {
    let Install { mut w, site, org_admin, user, .. } = install();
    let c = AccountCapture { login: Login::parse("u1").unwrap(), kind: AccountKind::User, created: Timestamp(1) };
    w.identity_cmd(user, IdentityCmd { cred: OPS, op: IdentityOp::Create(c) }).unwrap();
    audit(&mut w, site, site, user, "suspend").unwrap();
    assert_eq!(audit(&mut w, org_admin, org_admin, user, "suspend"), Err(IdentityErr::Forbidden));
    // A plain member of the install's own org is no site admin either.
    let op = AuthzOp::SetMember { user: UserId(org_admin), role: Some(OrgRole::Member) };
    w.authz_cmd(install_account(), AuthzCmd { cred: OPS, op }).unwrap();
    assert_eq!(audit(&mut w, org_admin, org_admin, user, "suspend"), Err(IdentityErr::Forbidden), "a member");
    assert_eq!(audit(&mut w, org_admin, site, user, "suspend"), Err(IdentityErr::Forbidden), "not the admin's cred");
    assert_eq!(audit(&mut w, site, site, user, ""), Err(IdentityErr::Forbidden));
    audit(&mut w, site, site, user, "unsuspend").unwrap();
    let f: IdentityFold = w.identity(user).fresh_leader();
    let lines: Vec<&str> = f.audit.iter().map(|a| &*a.action).collect();
    let id = site.0.0;
    assert_eq!(lines, [format!("suspend by root ({id}): INC-77"), format!("unsuspend by root ({id}): INC-77")]);
    let g = w.identity(user);
    let m = g.m(g.leader().unwrap());
    let reads = g.reads.clone();
    let mut fold = graftyard_raft::GroupFold::new(IdentityFold::new(user));
    assert_eq!(m.log_base().index.0, 0, "the whole log is in memory");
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
    }
    assert_eq!(fold.fold.audit, f.audit);
}
