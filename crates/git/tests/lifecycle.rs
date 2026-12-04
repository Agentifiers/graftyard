//! F59's repository finisher on three real `graftyard_raft::Member<RepoCmd>`s. The owner's editable `Authz` fold is
//! the commit point: only its `Live` name lets a create finish, and only a matching `Deleted` name lets a delete finish.

use graftyard_git::issue_ops::call::REPO_FORMAT_FORKS;
use graftyard_git::issue_ops::call::{IssueCall, REPO_FORMAT_ISSUES};
use graftyard_git::issue_ops::{IssueErr, IssueOp};
use graftyard_git::issues::{MergeMethod, RepoSettings, Visibility};
use graftyard_git::lifecycle::{
    FORK_REFS_MAX, Lifecycle, LifecycleErr, LifecycleOp, LifecycleOut, REPO_FORMAT_DETACH, REPO_FORMAT_LIFECYCLE,
    detach_of_step, fork_of_step, of_step,
};
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_git::repo::{
    REPO_FORMAT_LEASES, REPO_FORMAT_REPOS, REPO_FORMAT_V1, RepoCmd, RepoErr, RepoEvent, RepoFold, RepoOut, RepoScratch,
};
use graftyard_git::tiers::{ForkRow, created, deleted, get_rec};
use graftyard_identity::{
    AccountKind, Actor, AuthzEvent, AuthzFold, Credential, IdentityDep, NameEpoch, NamesEvent, NamesFold, OrgRole,
    Principal, RepoEntry, RepoName, ScopeSet, TokenKind, TokensEvent, TokensFold, UserId,
};
use graftyard_raft::{
    CallError, Command, CommitError, Envelope, Ev, Fold as _, Format, Member, MemberConfig, Record, ReleaseTag,
    Resolution, Role, Stored,
};
use graftyard_types::{
    AccountId, ChainId, DbId, Index, NameShard, NetworkId, PlacementName, PlacementRecord, Region, ReleaseId, RepoId,
    RequestId, SiteId, Timestamp, TokenShard, Ulid,
};
use smallvec::{SmallVec, smallvec};

const SITES: [SiteId; 3] = [SiteId(0), SiteId(1), SiteId(2)];
const REPO: RepoId = RepoId(DbId(7));
const OTHER_REPO: RepoId = RepoId(DbId(8));
const OWNER: AccountId = AccountId(DbId(100));
const OTHER_OWNER: AccountId = AccountId(DbId(200));
const ENTERPRISE: AccountId = AccountId(DbId(300));
const OTHER_ENTERPRISE: AccountId = AccountId(DbId(301));
const ADMIN: i64 = 10;
/// An admin of the install's own org, and no member of `OWNER`: a site admin (M7-WP13).
const SITE: i64 = 11;
const DAY: u64 = 86_400_000;

fn placement() -> PlacementRecord {
    PlacementRecord {
        name: PlacementName::Tri,
        sites: SITES.iter().copied().collect(),
        home: SITES[0],
        generation: 1,
        moving_from: None,
        at: Timestamp(1),
    }
}

fn config(me: SiteId, reads: &[Format]) -> MemberConfig {
    MemberConfig {
        chain: ChainId::Repo(REPO),
        me,
        record: placement(),
        regions: vec![(SITES[0], Region::Enam), (SITES[1], Region::Weur), (SITES[2], Region::Apac)],
        release: ReleaseTag { id: ReleaseId([3; 32]), seq: 1 },
        reads: reads.to_vec(),
    }
}

fn formats() -> Vec<Format> {
    vec![REPO_FORMAT_V1, REPO_FORMAT_ISSUES, REPO_FORMAT_REPOS, REPO_FORMAT_LIFECYCLE]
}

fn who(account: i64) -> Principal {
    Principal {
        actor: Actor::User(UserId(AccountId(DbId(account)))),
        scopes: ScopeSet(1),
        credential: Credential::Stored([account as u8; 32]),
        sso_orgs: SmallVec::new(),
    }
}

fn org(owner: AccountId, enterprise: Option<AccountId>) -> AuthzFold {
    let mut fold = AuthzFold::new(owner);
    fold.apply(&AuthzEvent::Opened { kind: AccountKind::Org, enterprise });
    fold
}

/// Editable dependencies. `read_authz = false` omits the owner's fold rather than supplying an empty one.
#[derive(Clone)]
struct Deps {
    owner: AuthzFold,
    other_owner: AuthzFold,
    read_authz: bool,
}

impl Deps {
    fn new() -> Deps {
        let mut owner = org(OWNER, Some(ENTERPRISE));
        owner.apply(&AuthzEvent::Member { user: UserId(AccountId(DbId(ADMIN))), role: Some(OrgRole::Admin) });
        let live =
            AuthzEvent::RepoName { key: Self::key(), entry: Some(RepoEntry::Live { repo: REPO, epoch: NameEpoch(1) }) };
        owner.apply(&live);
        let mut other_owner = org(OTHER_OWNER, Some(ENTERPRISE));
        other_owner.apply(&live);
        Deps { owner, other_owner, read_authz: true }
    }

    fn key() -> graftyard_identity::RepoNameKey {
        RepoName::parse("tool").unwrap().key()
    }

    fn name(&mut self, entry: Option<RepoEntry>) {
        self.owner.apply(&AuthzEvent::RepoName { key: Self::key(), entry });
    }

    fn read(&self, chain: ChainId) -> Option<IdentityDep> {
        match chain {
            ChainId::Names(_) => {
                let mut names = NamesFold::new(NameShard(0));
                for id in [ADMIN, SITE] {
                    names.apply(&NamesEvent::Account {
                        id: AccountId(DbId(id)),
                        suspended: false,
                        sessions_not_before: Timestamp(0),
                    });
                }
                Some(IdentityDep::Names(names))
            }
            ChainId::Tokens(shard) => {
                let mut tokens = TokensFold::new(TokenShard(0));
                for id in [ADMIN, SITE] {
                    tokens.apply(&TokensEvent::Stored {
                        hash: [id as u8; 32],
                        kind: TokenKind::Pat,
                        account: AccountId(DbId(id)),
                        scopes: ScopeSet(1),
                        expires: None,
                    });
                }
                tokens.shard = Some(shard);
                Some(IdentityDep::Tokens(tokens))
            }
            ChainId::Authz(OWNER) if self.read_authz => Some(IdentityDep::Authz(self.owner.clone())),
            ChainId::Authz(OWNER) => None,
            ChainId::Authz(OTHER_OWNER) => Some(IdentityDep::Authz(self.other_owner.clone())),
            ChainId::Authz(owner) if owner == graftyard_identity::install_account() => {
                let mut f = org(owner, None);
                f.apply(&AuthzEvent::Member { user: UserId(AccountId(DbId(SITE))), role: Some(OrgRole::Admin) });
                Some(IdentityDep::Authz(f))
            }
            ChainId::Authz(owner) => Some(IdentityDep::Authz(org(owner, None))),
            other => panic!("no dep {other}"),
        }
    }
}

/// Three members of one repository group, with the same commit/deps plumbing as `transfer.rs`.
struct G {
    now: Timestamp,
    members: Vec<Option<Member<RepoCmd>>>,
    disks: Vec<Stored<RepoFold>>,
    inbox: Vec<Envelope<Ev<RepoCmd>>>,
    resolutions: Vec<Resolution<RepoCmd>>,
    deps: Deps,
    boots: u64,
    next: u128,
}

impl G {
    fn new() -> G {
        G::with_reads(formats())
    }

    fn with_reads(reads: Vec<Format>) -> G {
        let mut g = G {
            now: Timestamp(10_000),
            members: Vec::new(),
            disks: SITES.iter().map(|_| Stored::new(RepoFold::new(REPO, OWNER))).collect(),
            inbox: Vec::new(),
            resolutions: Vec::new(),
            deps: Deps::new(),
            boots: 0,
            next: 1,
        };
        for site in SITES {
            g.boots += 1;
            let (member, ready) =
                Member::restore(config(site, &reads), g.disks[site.0 as usize].clone(), g.now, g.boots)
                    .expect("restore");
            g.members.push(Some(member));
            let ((), out) = ready.persist(&mut g.disks[site.0 as usize]);
            g.inbox.extend(out.early.into_iter().chain(out.messages));
        }
        for _ in 0..3 {
            g.on(SITES[0], |member, now| member.campaign(now));
            g.deliver();
            if g.m(SITES[0]).role() == Role::Leader {
                break;
            }
        }
        assert_eq!(g.m(SITES[0]).role(), Role::Leader);
        g.pass(2_000);
        g
    }

    fn m(&self, site: SiteId) -> &Member<RepoCmd> {
        self.members[site.0 as usize].as_ref().expect("member is up")
    }

    fn on<R>(
        &mut self,
        site: SiteId,
        f: impl FnOnce(&mut Member<RepoCmd>, Timestamp) -> graftyard_raft::Ready<RepoCmd, R>,
    ) -> R {
        let now = self.now;
        let member = self.members[site.0 as usize].as_mut().expect("member is up");
        let (result, out) = f(member, now).persist(&mut self.disks[site.0 as usize]);
        let mut outs = vec![out];
        while let Some(mut out) = outs.pop() {
            self.inbox.extend(out.early.drain(..).chain(out.messages.drain(..)));
            self.resolutions.append(&mut out.resolutions);
            let member = self.members[site.0 as usize].as_mut().expect("member is up");
            let disk = &mut self.disks[site.0 as usize];
            if let Some(ack) = out.self_ack.take() {
                outs.push(member.self_ack(now, ack).persist(disk).1);
            }
            for dep in out.deps.drain(..) {
                let read: Vec<_> =
                    dep.chains.iter().filter_map(|chain| Some((*chain, self.deps.read(*chain)?))).collect();
                outs.push(member.deps_read(now, dep.id, read).persist(disk).1);
            }
        }
        result
    }

    fn deliver(&mut self) {
        for _ in 0..10_000 {
            if self.inbox.is_empty() {
                return;
            }
            for envelope in std::mem::take(&mut self.inbox) {
                if self.members[envelope.to.0 as usize].is_none() {
                    continue;
                }
                let Envelope { from, to, msg } = envelope;
                self.on(to, |member, now| member.step(now, from, msg));
            }
        }
        panic!("messages never settled");
    }

    fn pass(&mut self, ms: u64) {
        let end = self.now.0 + ms;
        while self.now.0 < end {
            self.now = Timestamp((self.now.0 + 1_000).min(end));
            for site in SITES {
                if self.members[site.0 as usize].is_some() {
                    self.on(site, |member, now| member.tick(now));
                }
            }
            self.deliver();
        }
    }

    fn rid(&mut self) -> RequestId {
        self.next += 1;
        RequestId(Ulid(self.next << 64))
    }

    fn commit(&mut self, cmd: RepoCmd) -> Result<RepoOut, RepoErr> {
        let rid = self.rid();
        let admitted = self.on(SITES[0], |member, now| member.commit(now, rid, cmd)).expect("admitted");
        self.pass(2_000);
        let result = self.resolutions.iter().rev().find_map(|resolution| match resolution {
            Resolution::Ticket { ticket, result } if *ticket == admitted.ticket => Some(result.clone()),
            _ => None,
        });
        match result {
            Some(Ok(acked)) => Ok(acked.out),
            Some(Err(CommitError::Refused { err, .. })) => Err(err),
            other => panic!("unresolved: {:?}", other.map(|result| result.is_ok())),
        }
    }

    fn lifecycle(&mut self, op: LifecycleOp) -> Result<LifecycleOut, LifecycleErr> {
        let request = self.rid();
        match self.commit(RepoCmd::Lifecycle(Lifecycle { op, request })) {
            Ok(RepoOut::Lifecycle(out)) => Ok(out),
            Err(RepoErr::Lifecycle(err)) => Err(err),
            other => panic!("unexpected lifecycle result: {other:?}"),
        }
    }

    fn issue(&mut self, op: IssueOp<graftyard_git::blob::BlobRef>) -> Result<RepoOut, RepoErr> {
        let request = self.rid();
        let call = IssueCall::new(op, who(ADMIN), request, serde_json::Value::Null);
        self.commit(RepoCmd::Issue(Box::new(call)))
    }

    fn settings(&self, site: SiteId) -> Option<RepoSettings> {
        let scratch: RepoScratch<'_> = self.m(site).group_fold().fold.scratch();
        get_rec(scratch.core(), "settings", &[])
    }

    fn created(&self, site: SiteId) -> Option<Timestamp> {
        created(self.m(site).group_fold().fold.scratch().core())
    }

    fn deleted(&self, site: SiteId) -> Option<(Timestamp, Option<AccountId>)> {
        deleted(self.m(site).group_fold().fold.scratch().core())
    }
}

fn settings(description: &str) -> RepoSettings {
    RepoSettings {
        owner: OWNER,
        enterprise: Some(ENTERPRISE),
        visibility: Visibility::Private,
        default_branch: RefName::parse(b"refs/heads/main").unwrap(),
        archived: false,
        description: Some(description.into()),
        homepage: None,
        topics: SmallVec::new(),
        has_issues: true,
        has_wiki: false,
        has_projects: false,
        merge_methods: smallvec![MergeMethod::Merge],
        delete_branch_on_merge: false,
        allow_auto_merge: false,
        allow_update_branch: false,
        check_retention_days: 90,
    }
}

/// The root `REPO` is forked from, and so its network.
const ROOT: RepoId = RepoId(DbId(5));
const NETWORK: NetworkId = NetworkId(DbId(5));
const CUT: Index = Index(42);

fn rf(name: &str) -> RefName {
    RefName::parse(name.as_bytes()).unwrap()
}

fn fork_op(refs: Vec<(RefName, ObjectId)>) -> LifecycleOp {
    LifecycleOp::Fork {
        settings: settings("a fork"),
        name: RepoName::parse("tool").unwrap(),
        network: NETWORK,
        parent: ROOT,
        cut: CUT,
        refs,
    }
}

fn fork_refs() -> Vec<(RefName, ObjectId)> {
    vec![(rf("refs/heads/main"), ObjectId([1; 20])), (rf("refs/tags/v1"), ObjectId([2; 20]))]
}

fn init(g: &mut G, settings: RepoSettings) -> Result<LifecycleOut, LifecycleErr> {
    g.lifecycle(LifecycleOp::Init(settings))
}

fn delete(g: &mut G, retain_until: Timestamp) -> Result<LifecycleOut, LifecycleErr> {
    g.lifecycle(LifecycleOp::Delete { retain_until })
}

#[test]
fn init_commits_settings_and_created_once() {
    let mut g = G::new();
    let wanted = settings("from the create commit point");
    assert_eq!(init(&mut g, wanted.clone()), Ok(LifecycleOut { changed: true }));
    assert_eq!(init(&mut g, wanted.clone()), Ok(LifecycleOut { changed: false }));
    g.pass(4_000);
    for site in SITES {
        assert!(g.created(site).is_some(), "{site:?} has the Created row");
        assert_eq!(g.settings(site), Some(wanted.clone()), "the no-op keeps the first settings");
    }
}

#[test]
fn a_forks_first_touch_writes_genesis_settings_created_and_the_parents_refs() {
    let mut reads = formats();
    reads.push(REPO_FORMAT_FORKS);
    let mut g = G::with_reads(reads);
    assert_eq!(g.lifecycle(fork_op(fork_refs())), Ok(LifecycleOut { changed: true }));
    g.pass(4_000);
    for site in SITES {
        let scratch: RepoScratch<'_> = g.m(site).group_fold().fold.scratch();
        let core = scratch.core();
        let row = graftyard_git::tiers::fork(core);
        assert_eq!(row, Some(ForkRow { network: NETWORK, fork_of: Some((ROOT, CUT)) }), "{site:?}");
        assert_eq!(graftyard_git::tiers::network(core, REPO), NETWORK);
        assert!(created(core).is_some(), "{site:?} has the Created row");
        assert_eq!(get_rec::<RepoSettings>(core, "settings", &[]), Some(settings("a fork")));
        for (name, oid) in fork_refs() {
            assert_eq!(scratch.get(&name), Some(oid), "{site:?} reads {name:?}");
        }
    }
    assert_eq!(g.lifecycle(fork_op(fork_refs())), Ok(LifecycleOut { changed: false }), "a re-sent first touch");
}

#[test]
fn a_fork_first_touch_is_refused_off_its_rules() {
    let mut reads = formats();
    reads.push(REPO_FORMAT_FORKS);
    let mut g = G::with_reads(reads);
    let pull = vec![(rf("refs/pull/1/head"), ObjectId([3; 20]))];
    assert_eq!(g.lifecycle(fork_op(pull)), Err(LifecycleErr::Invalid));
    let twice = vec![(rf("refs/heads/main"), ObjectId([3; 20])), (rf("refs/heads/main"), ObjectId([4; 20]))];
    assert_eq!(g.lifecycle(fork_op(twice)), Err(LifecycleErr::Invalid), "a ref named twice");
    let LifecycleOp::Fork { settings, name, parent, cut, refs, .. } = fork_op(fork_refs()) else { unreachable!() };
    let own = LifecycleOp::Fork { settings, name, network: NetworkId::of_root(REPO), parent, cut, refs };
    assert_eq!(g.lifecycle(own), Err(LifecycleErr::Invalid), "a fork's network is never its own");
    let many: Vec<(RefName, ObjectId)> =
        (0..=FORK_REFS_MAX).map(|i| (rf(&format!("refs/heads/b{i}")), ObjectId([4; 20]))).collect();
    assert_eq!(g.lifecycle(fork_op(many)), Err(LifecycleErr::Invalid));
    g.deps.name(None);
    assert_eq!(g.lifecycle(fork_op(fork_refs())), Err(LifecycleErr::NotLive));
    for site in SITES {
        assert_eq!(g.created(site), None);
        assert_eq!(g.settings(site), None);
    }
}

#[test]
fn init_refuses_when_not_live() {
    for entry in [None, Some(RepoEntry::Live { repo: OTHER_REPO, epoch: NameEpoch(2) })] {
        let mut g = G::new();
        g.deps.name(entry);
        assert_eq!(init(&mut g, settings("after abort")), Err(LifecycleErr::NotLive));
        for site in SITES {
            assert_eq!(g.created(site), None);
            assert_eq!(g.settings(site), None);
        }
    }
}

#[test]
fn init_refuses_wrong_owner_or_enterprise() {
    let mut g = G::new();
    let cases = [
        RepoSettings { owner: OTHER_OWNER, ..settings("another owner") },
        RepoSettings { enterprise: Some(OTHER_ENTERPRISE), ..settings("another enterprise") },
    ];
    for wanted in cases {
        assert_eq!(init(&mut g, wanted), Err(LifecycleErr::WrongOwner));
    }
    for site in SITES {
        assert_eq!(g.created(site), None);
        assert_eq!(g.settings(site), None);
    }
}

#[test]
fn init_refuses_without_the_authz_dep() {
    let mut g = G::new();
    g.deps.read_authz = false;
    assert_eq!(init(&mut g, settings("no authorization read")), Err(LifecycleErr::NotRead));
    for site in SITES {
        assert_eq!(g.created(site), None);
        assert_eq!(g.settings(site), None);
    }
}

#[test]
fn init_after_delete_is_gone() {
    let mut g = G::new();
    let retain_until = Timestamp(g.now.0 + DAY);
    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: true }));
    assert_eq!(init(&mut g, settings("too late")), Err(LifecycleErr::Gone));
}

#[test]
fn init_after_an_edge_init_repo_keeps_the_edge_settings() {
    let mut g = G::new();
    assert!(g.issue(IssueOp::InitRepo(settings("edge"))).is_ok());
    assert_eq!(init(&mut g, settings("finisher")), Ok(LifecycleOut { changed: false }));
    for site in SITES {
        assert_eq!(g.settings(site).and_then(|settings| settings.description), Some("edge".into()));
    }
}

#[test]
fn delete_needs_the_deleted_name_and_matching_retain_until() {
    let mut g = G::new();
    assert_eq!(init(&mut g, settings("created")), Ok(LifecycleOut { changed: true }));

    let retain_until = Timestamp(g.now.0 + 90 * DAY);
    assert_eq!(delete(&mut g, retain_until), Err(LifecycleErr::NotDeleted));

    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    assert_eq!(delete(&mut g, Timestamp(retain_until.0 + 1)), Err(LifecycleErr::NotDeleted));

    let at_entry = g.now;
    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until: at_entry }));
    assert_eq!(delete(&mut g, at_entry), Err(LifecycleErr::Invalid));

    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: true }));
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: false }));
    g.pass(4_000);
    for site in SITES {
        assert_eq!(g.deleted(site), Some((retain_until, None)), "{site:?} has the finisher's tombstone");
    }

    let open = IssueOp::OpenIssue {
        title: "after delete".into(),
        body: "".into(),
        labels: SmallVec::new(),
        assignees: SmallVec::new(),
    };
    assert!(matches!(g.issue(open), Err(RepoErr::Issue { err: IssueErr::NotFound, .. })));
}

#[test]
fn lifecycle_wire_shape() {
    let request = RequestId(Ulid(0x59));
    let cmd = RepoCmd::Lifecycle(Lifecycle { op: LifecycleOp::Init(settings("wire")), request });
    assert_eq!(cmd.format(), REPO_FORMAT_LIFECYCLE);
    assert_eq!((REPO_FORMAT_LIFECYCLE.family, REPO_FORMAT_LIFECYCLE.version), (32, 17));

    let value = serde_json::to_value(&cmd).unwrap();
    assert_eq!(value["lifecycle"]["format"], serde_json::json!([32, 17]));
    assert_eq!(serde_json::from_value::<RepoCmd>(value.clone()).unwrap(), cmd);
    let mut wrong = value;
    wrong["lifecycle"]["format"] = serde_json::json!([32, 16]);
    assert!(serde_json::from_value::<RepoCmd>(wrong).is_err());

    let mut encoded = Vec::new();
    cmd.encode(&mut encoded);
    assert_eq!(encoded.first(), Some(&0x4c));

    let mut old = G::with_reads(vec![REPO_FORMAT_V1, REPO_FORMAT_ISSUES, REPO_FORMAT_REPOS, REPO_FORMAT_LEASES]);
    let rid = old.rid();
    let result = old.on(SITES[0], |member, now| member.commit(now, rid, cmd));
    assert!(matches!(result, Err(CallError::Unsupported(unsupported)) if unsupported.format == REPO_FORMAT_LIFECYCLE));
    assert_eq!(old.created(SITES[0]), None);

    let fork = RepoCmd::Lifecycle(Lifecycle { op: fork_op(fork_refs()), request });
    assert_eq!(fork.format(), REPO_FORMAT_FORKS);
    let value = serde_json::to_value(&fork).unwrap();
    assert_eq!(value["lifecycle"]["format"], serde_json::json!([32, 34]));
    assert_eq!(serde_json::from_value::<RepoCmd>(value.clone()).unwrap(), fork);
    let mut labelled = value;
    labelled["lifecycle"]["format"] = serde_json::json!([32, 17]);
    assert!(serde_json::from_value::<RepoCmd>(labelled).is_err(), "a Fork is never read as 32.17");

    use graftyard_identity::finish::RepoStep;
    let json_settings = RepoSettings { owner: OTHER_OWNER, enterprise: Some(OTHER_ENTERPRISE), ..settings("a fork") };
    let init = serde_json::to_string(&json_settings).unwrap().into_boxed_str();
    let step = RepoStep::Fork {
        owner: OWNER,
        enterprise: Some(ENTERPRISE),
        init: init.clone(),
        name: RepoName::parse("tool").unwrap(),
        network: NETWORK,
        parent: ROOT,
    };
    let mapped = fork_of_step(&step, CUT, fork_refs(), request).expect("Fork maps").expect("valid settings JSON");
    assert_eq!(mapped, Lifecycle { op: fork_op(fork_refs()), request });
    assert!(of_step(&step, request).is_none(), "of_step has no parent refs");
    assert!(detach_of_step(&step, CUT, fork_refs(), Some(copied()), request).is_none(), "a Fork is not a Detach");
    let detach = RepoStep::Detach {
        owner: OWNER,
        enterprise: Some(ENTERPRISE),
        init: init.clone(),
        name: RepoName::parse("tool").unwrap(),
        parent: ROOT,
    };
    let mapped = detach_of_step(&detach, CUT, fork_refs(), Some(copied()), request).expect("Detach maps").unwrap();
    let want = LifecycleOp::Detach {
        settings: settings("a fork"),
        name: RepoName::parse("tool").unwrap(),
        parent: ROOT,
        cut: CUT,
        refs: fork_refs(),
        pack: Some(copied()),
    };
    assert_eq!(mapped, Lifecycle { op: want.clone(), request });
    assert!(of_step(&detach, request).is_none(), "of_step has no parent refs");
    let cmd = RepoCmd::Lifecycle(Lifecycle { op: want, request });
    assert_eq!(cmd.format(), REPO_FORMAT_DETACH);
    let value = serde_json::to_value(&cmd).unwrap();
    assert_eq!(value["lifecycle"]["format"], serde_json::json!([32, 58]));
    assert_eq!(serde_json::from_value::<RepoCmd>(value).unwrap(), cmd);
    let step = RepoStep::Init { owner: OWNER, enterprise: Some(ENTERPRISE), init };
    assert!(fork_of_step(&step, CUT, Vec::new(), request).is_none());
}

#[test]
fn of_step_maps_init_and_delete_only() {
    use graftyard_identity::finish::RepoStep;

    let request = RequestId(Ulid(0x5959));
    let json_settings = RepoSettings { owner: OTHER_OWNER, enterprise: Some(OTHER_ENTERPRISE), ..settings("step") };
    let init = serde_json::to_string(&json_settings).unwrap();
    let step = RepoStep::Init { owner: OWNER, enterprise: Some(ENTERPRISE), init: init.into_boxed_str() };
    let command = of_step(&step, request).expect("Init maps").expect("valid settings JSON");
    assert_eq!(command.request, request);
    let expected = RepoSettings { owner: OWNER, enterprise: Some(ENTERPRISE), ..json_settings };
    assert_eq!(command.op, LifecycleOp::Init(expected));

    let retain_until = Timestamp(123_456);
    let step = RepoStep::Delete { retain_until };
    let command = of_step(&step, request).expect("Delete maps").unwrap();
    assert_eq!(command, Lifecycle { op: LifecycleOp::Delete { retain_until }, request });

    let movement = RepoStep::Move { to: placement() };
    assert!(of_step(&movement, request).is_none());
    let transfer = RepoStep::Settings { owner: OTHER_OWNER, enterprise: Some(OTHER_ENTERPRISE) };
    assert!(of_step(&transfer, request).is_none());
}

#[test]
fn edge_init_repo_after_abort_is_refused() {
    let mut g = G::new();
    g.deps.name(None);
    assert!(matches!(
        g.issue(IssueOp::InitRepo(settings("late edge create"))),
        Err(RepoErr::Issue { err: IssueErr::NotFound, .. })
    ));
    for site in SITES {
        assert_eq!(g.created(site), None);
        assert_eq!(g.settings(site), None);
    }
}

/// `repo-purge`'s gate on real members: a voter that was away while the tombstone committed is joined but behind it,
/// so its own fold answers `purgeable = false`, and the purge refuses though the other two hold the tombstone. Once it
/// catches up, the gate passes.
#[test]
fn a_voter_behind_the_tombstone_is_not_purgeable_and_the_purge_refuses() {
    use graftyard_git::purge::{Facts, Refused, Status, gate, purgeable};
    let mut g = G::new();
    assert_eq!(init(&mut g, settings("created")), Ok(LifecycleOut { changed: true }));
    let retain_until = Timestamp(g.now.0 + 90 * DAY);
    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    let away = g.members[2].take();
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: true }));
    // Site 1 learns that commit from the leader's next append: the same delete again, which changes nothing.
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: false }));
    g.members[2] = away;
    let check = |g: &G| {
        let members: Vec<(ChainId, SiteId, Box<str>, Status)> = SITES
            .iter()
            .map(|s| {
                let st = Status::Joined {
                    commit: 0,
                    purgeable: purgeable(&g.m(*s).group_fold().fold),
                    changing: false,
                    config: None,
                };
                (ChainId::Repo(REPO), *s, format!("repo:7#1#f{}", s.0).into_boxed_str(), st)
            })
            .collect();
        gate(&Facts { deleted: Some(retain_until), now: g.now, early: true, members: &members }).map(|_| ())
    };
    assert!(g.deleted(SITES[0]).is_some() && g.deleted(SITES[1]).is_some());
    assert_eq!(g.deleted(SITES[2]), None, "the voter that was away is joined but behind the tombstone");
    assert!(!purgeable(&g.m(SITES[2]).group_fold().fold));
    assert_eq!(check(&g), Err(Refused::NoTombstone { chain: ChainId::Repo(REPO), member: "repo:7#1#f2".into() }));
    g.pass(4_000);
    assert!(g.deleted(SITES[2]).is_some(), "caught up");
    assert_eq!(check(&g), Ok(()));
}

/// `purge-outside` (R27) on real members, graft-m4a's shape: site 1's first-generation voter is away while the group
/// replaces it through `Degraded { lost: 1 }` and `Normal` with `#4#f1`, then the repository is deleted. The stale
/// voter keeps its old config and never holds the tombstone, which refused every try on main; it is outside the
/// newest committed config, so the purge passes and retires it first.
#[test]
fn a_voter_a_replacement_removed_does_not_block_the_purge() {
    use graftyard_git::purge::{Facts, Refused, Status, changing, gate, purgeable};
    use graftyard_raft::GroupConfig;
    use graftyard_types::{Member as Ref, MemberKind, Placement};
    let chain = ChainId::Repo(REPO);
    let placement = |v1: u32| -> Box<Placement> {
        let m = |s: u8, g: u32| Ref::new(chain, SiteId(s), MemberKind::Full, s, g);
        let raw =
            serde_json::json!({ "voters": [m(0, 1), m(1, v1), m(2, 1)], "learners": [], "home": 0, "generation": v1 });
        Box::new(serde_json::from_value(raw).unwrap())
    };
    let mut g = G::new();
    assert_eq!(init(&mut g, settings("created")), Ok(LifecycleOut { changed: true }));
    let stale = g.members[1].take().expect("site 1 is up");
    let degraded = GroupConfig::Degraded { placement: placement(1), lost: SITES[1] };
    g.on(SITES[0], |m, now| m.reconfigure(now, degraded)).expect("degraded");
    g.pass(2_000);
    g.boots += 1;
    g.disks[1] = Stored::new(RepoFold::new(REPO, OWNER));
    let (fresh, ready) = Member::restore(config(SITES[1], &formats()), g.disks[1].clone(), g.now, g.boots).unwrap();
    g.members[1] = Some(fresh);
    let ((), out) = ready.persist(&mut g.disks[1]);
    g.inbox.extend(out.early.into_iter().chain(out.messages));
    let index = g.on(SITES[0], |m, now| m.reconfigure(now, GroupConfig::Normal(placement(4)))).expect("normal");
    g.pass(4_000);
    assert!(g.m(SITES[0]).committed_config().is_some_and(|c| c.0 >= index), "the replacement committed");
    let retain_until = Timestamp(g.now.0 + 90 * DAY);
    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: true }));
    // The followers learn that commit from the leader's next append: the same delete again, which changes nothing.
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: false }));
    assert!(SITES.iter().all(|s| g.deleted(*s).is_some()), "the config's voters hold the tombstone");
    let status = |m: &Member<RepoCmd>| Status::Joined {
        commit: 0,
        purgeable: purgeable(&m.group_fold().fold),
        changing: changing(m.committed_config().map(|c| &c.1), m.latest_config(), false),
        config: m.committed_config().map(|(i, c)| (i.0, c.clone())),
    };
    let named = |name: &str, s: Status| (chain, SiteId(0), Box::<str>::from(name), s);
    let members = [
        named("repo:7#1#f0", status(g.m(SITES[0]))),
        named("repo:7#1#f1", status(&stale)),
        named("repo:7#1#f2", status(g.m(SITES[2]))),
        named("repo:7#4#f1", status(g.m(SITES[1]))),
    ];
    assert!(!purgeable(&stale.group_fold().fold), "the stale voter never got the tombstone");
    let order = gate(&Facts { deleted: Some(retain_until), now: g.now, early: true, members: &members })
        .map(|o| o.into_iter().map(|r| (members[r.at].2.to_string(), r.outside.is_some())).collect::<Vec<_>>());
    let first = order.as_ref().map(|o| o[0].clone());
    assert_eq!(first, Ok(("repo:7#1#f1".to_string(), true)), "{order:?}");
    // The replacement behind the tombstone still refuses: it is in the config.
    let mut behind = members.clone();
    behind[3].3 = Status::Joined {
        commit: 0,
        purgeable: false,
        changing: false,
        config: g.m(SITES[1]).committed_config().map(|(i, c)| (i.0, c.clone())),
    };
    let r = gate(&Facts { deleted: Some(retain_until), now: g.now, early: true, members: &behind }).map(|_| ());
    assert_eq!(r, Err(Refused::NoTombstone { chain, member: "repo:7#4#f1".into() }));
}

// ---- M7-WP13: the site admin's unlock, bypass and undelete (BF-85's repository half) ----

/// A group that reads 32.46 and holds an id block, so issues open.
fn site_group() -> G {
    let mut g = G::with_reads(site_reads());
    g.on(SITES[0], |m, now| m.id_block(now, graftyard_identity::IdBlock::whole(0, 77).unwrap())).unwrap();
    g.pass(2_000);
    g
}

fn site_reads() -> Vec<Format> {
    let mut r = formats();
    r.push(graftyard_git::repo::REPO_FORMAT_SITE_ADMIN);
    r
}

fn as_site_admin(account: i64) -> Principal {
    Principal { actor: Actor::SiteAdmin(UserId(AccountId(DbId(account)))), ..who(account) }
}

fn open_issue(title: &str) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::OpenIssue { title: title.into(), body: "".into(), labels: SmallVec::new(), assignees: SmallVec::new() }
}

impl G {
    fn issue_as(&mut self, p: Principal, op: IssueOp<graftyard_git::blob::BlobRef>) -> Result<RepoOut, RepoErr> {
        let request = self.rid();
        // Through the wire, as the edge sends it.
        let cmd = RepoCmd::Issue(Box::new(IssueCall::new(op, p, request, serde_json::Value::Null)));
        let cmd = serde_json::from_value::<RepoCmd>(serde_json::to_value(&cmd).unwrap()).unwrap();
        self.commit(cmd)
    }

    fn unlock(&mut self, account: i64, minutes: u64) -> Result<RepoOut, RepoErr> {
        let request = self.rid();
        let cmd = graftyard_git::site_admin::SiteAdminCmd {
            cred: who(account).credential_shard(),
            until: Timestamp(self.now.0 + minutes * 60_000),
            reason: "INC-318: raft learner stuck; owners unavailable".into(),
            request,
        };
        self.commit(RepoCmd::SiteAdmin(cmd))
    }

    fn log(&self) -> Vec<graftyard_git::tiers::SiteAdminRow> {
        graftyard_git::tiers::site_admin_log(self.m(SITES[0]).group_fold().fold.scratch().core())
    }

    /// The events of every committed entry, in order.
    fn events(&self) -> Vec<graftyard_git::repo::RepoEvent> {
        let m = self.m(SITES[0]);
        m.log()[..m.state().commit.0 as usize]
            .iter()
            .flat_map(|e| match &e.body {
                graftyard_raft::EntryBody::Events(evs) => evs.clone(),
                _ => Vec::new(),
            })
            .collect()
    }
}

/// BF-85: a site admin reads and repairs a private repository they are not a member of, only under an unlock they
/// took with a reason, and each write's own entry carries the bypass naming them; the plain user, a site admin with no
/// unlock or a lapsed one, and a non-admin are refused, and nothing commits for them.
#[test]
fn a_site_admin_writes_a_private_repository_only_under_an_audited_unlock() {
    use graftyard_git::issues::SiteAdminAction as A;
    use graftyard_git::repo::RepoEvent;
    use graftyard_git::site_admin::SiteAdminErr;
    let mut g = site_group();
    assert_eq!(init(&mut g, settings("private")), Ok(LifecycleOut { changed: true }));
    let site = AccountId(DbId(SITE));
    // Not a member: as the plain user, and as a site admin with no unlock, the write is refused.
    assert!(matches!(g.issue_as(who(SITE), open_issue("plain")), Err(RepoErr::Issue { .. })));
    assert!(matches!(g.issue_as(as_site_admin(SITE), open_issue("no unlock")), Err(RepoErr::Issue { .. })));
    // A non-admin cannot unlock.
    assert_eq!(
        g.unlock(ADMIN, 60),
        Err(RepoErr::SiteAdmin(SiteAdminErr::Forbidden)),
        "the owner's admin is no site admin"
    );
    assert_eq!(g.unlock(SITE, 121), Err(RepoErr::SiteAdmin(SiteAdminErr::Invalid)), "past two hours");
    assert!(g.log().is_empty(), "a refused unlock writes nothing");
    // The unlock, then a repair under it.
    assert_eq!(g.unlock(SITE, 60), Ok(RepoOut::SiteAdmin));
    assert!(
        matches!(g.issue_as(who(SITE), open_issue("plain after")), Err(RepoErr::Issue { .. })),
        "a user token is no bypass"
    );
    let r = g.issue_as(as_site_admin(SITE), open_issue("repair"));
    assert!(r.is_ok(), "{r:?}");
    let evs = g.events();
    let at = evs.iter().position(|e| matches!(e, RepoEvent::IssueOpened { .. })).expect("the repair committed");
    assert!(
        matches!(&evs[at + 1], RepoEvent::SiteAdmin { admin, action: A::Bypass, reason, until: Some(_) } if *admin == site && reason.starts_with("INC-318")),
        "the bypass is audited in the write's own entry: {:?}",
        &evs[at..]
    );
    let log = g.log();
    assert_eq!(log.iter().map(|r| (r.admin, r.action)).collect::<Vec<_>>(), vec![(site, A::Unlock), (site, A::Bypass)]);
    // The unlock lapses on its own.
    g.pass(61 * 60_000);
    assert!(matches!(g.issue_as(as_site_admin(SITE), open_issue("lapsed")), Err(RepoErr::Issue { .. })));
    assert_eq!(g.log().len(), 2, "nothing after the unlock lapsed");
    // A site admin rides only in 32.46: the flag in another format is refused before it reaches a member.
    let call = IssueCall::new(open_issue("x"), as_site_admin(SITE), g.rid(), serde_json::Value::Null);
    let mut v = serde_json::to_value(RepoCmd::Issue(Box::new(call))).unwrap();
    assert_eq!(v["issue"]["format"], serde_json::json!([32, 46]));
    v["issue"]["format"] = serde_json::json!([32, 1]);
    assert!(serde_json::from_value::<RepoCmd>(v).is_err());
}

/// BF-85's undelete: a deleted repository comes back with its history once the owner's chain names it `Live` again,
/// the tombstone cleared by an event naming the site admin; before that the step is refused, and a second step
/// commits nothing.
#[test]
fn an_undelete_clears_the_tombstone_and_keeps_the_history() {
    use graftyard_git::issues::SiteAdminAction as A;
    let mut g = site_group();
    assert_eq!(init(&mut g, settings("kept")), Ok(LifecycleOut { changed: true }));
    let r = g.issue(open_issue("before the delete"));
    assert!(r.is_ok(), "{r:?}");
    let retain_until = Timestamp(g.now.0 + 90 * DAY);
    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: true }));
    let site = AccountId(DbId(SITE));
    let undelete = LifecycleOp::Undelete { admin: site, reason: "deleted by mistake".into() };
    assert_eq!(g.lifecycle(undelete.clone()), Err(LifecycleErr::NotLive), "the commit point has not committed");
    g.deps.name(Some(RepoEntry::Live { repo: REPO, epoch: NameEpoch(2) }));
    assert_eq!(g.lifecycle(undelete.clone()), Ok(LifecycleOut { changed: true }));
    assert_eq!(g.lifecycle(undelete), Ok(LifecycleOut { changed: false }));
    g.pass(4_000);
    for s in SITES {
        assert_eq!(g.deleted(s), None, "{s:?} holds no tombstone");
    }
    assert_eq!(g.log().iter().map(|r| (r.admin, r.action)).collect::<Vec<_>>(), vec![(site, A::Undelete)]);
    // The history is all there: the issue opened before the delete keeps number 1, and the next is 2.
    match g.issue(open_issue("after the undelete")) {
        Ok(RepoOut::Issue(o)) => {
            assert_eq!(o.out, graftyard_git::issue_ops::IssueOut::Number(graftyard_git::issues::IssueNumber(2)))
        }
        other => panic!("{other:?}"),
    }
}

/// AGENTS.md, Conventions: every entry this group committed, its 32.46 entries included, passes a fresh follower's
/// `verify` in order. The rules 32.46 adds live in `decide` for a site admin's commands alone (`Repo::check` refuses
/// nothing a `SiteAdmin` event carries), so committed history verifies unchanged and needs no activation point.
#[test]
fn committed_history_with_site_admin_entries_verifies_on_a_fresh_follower() {
    let mut g = site_group();
    assert_eq!(init(&mut g, settings("verify")), Ok(LifecycleOut { changed: true }));
    let r = g.issue(open_issue("one"));
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(g.unlock(SITE, 30), Ok(RepoOut::SiteAdmin));
    assert!(g.issue_as(as_site_admin(SITE), open_issue("two")).is_ok());
    let retain_until = Timestamp(g.now.0 + 90 * DAY);
    g.deps.name(Some(RepoEntry::Deleted { repo: REPO, retain_until }));
    assert_eq!(delete(&mut g, retain_until), Ok(LifecycleOut { changed: true }));
    g.deps.name(Some(RepoEntry::Live { repo: REPO, epoch: NameEpoch(2) }));
    let undelete = LifecycleOp::Undelete { admin: AccountId(DbId(SITE)), reason: "r".into() };
    assert_eq!(g.lifecycle(undelete), Ok(LifecycleOut { changed: true }));
    let m = g.m(SITES[0]);
    let reads = site_reads();
    let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(REPO, OWNER));
    assert_eq!(m.log_base().index.0, 0, "the whole log is in memory");
    let mut site_admin = 0;
    for (i, e) in m.log().iter().enumerate() {
        let view = graftyard_raft::FoldView {
            fold: &fold.fold,
            id_block: fold.id_block(),
            unapplied: &[],
            index: e.index,
            prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
            boot: m.digests()[0],
            reads: &reads,
            release: config(SITES[1], &reads).release,
        };
        graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("entry {:?}: {r:?}", e.index));
        site_admin += usize::from(e.format == graftyard_git::repo::REPO_FORMAT_SITE_ADMIN);
        fold.apply(e);
    }
    assert_eq!(site_admin, 3, "the unlock, the bypassed write and the undelete");
}

// ---- M7-WP14 residency: a detached fork's first touch (32.58) ----

fn detach_reads() -> Vec<Format> {
    let mut r = formats();
    r.extend([REPO_FORMAT_FORKS, REPO_FORMAT_DETACH]);
    r
}

fn copied() -> graftyard_git::pack::PackRef {
    graftyard_git::pack::PackRef::Stored {
        id: graftyard_git::PackId(Ulid(0x77)),
        checksum: graftyard_types::Digest([7; 32]),
        bytes: 4_096,
        sites: graftyard_types::SiteSet(3),
    }
}

fn detach_op(refs: Vec<(RefName, ObjectId)>, pack: Option<graftyard_git::pack::PackRef>) -> LifecycleOp {
    LifecycleOp::Detach {
        settings: settings("a detached fork"),
        name: RepoName::parse("tool").unwrap(),
        parent: ROOT,
        cut: CUT,
        refs,
        pack,
    }
}

/// A detached fork is its own network's root: `detached` names the parent and cut, no `fork` row is written (so the
/// chain never reads the parent's packs), and the copied refs are readable on every member.
#[test]
fn a_detached_forks_first_touch_is_its_own_network_with_the_copied_refs() {
    let mut g = G::with_reads(detach_reads());
    let op = detach_op(fork_refs(), Some(copied()));
    assert_eq!(g.lifecycle(op.clone()), Ok(LifecycleOut { changed: true }));
    g.pass(4_000);
    for site in SITES {
        let scratch: RepoScratch<'_> = g.m(site).group_fold().fold.scratch();
        let core = scratch.core();
        assert_eq!(graftyard_git::tiers::detached(core), Some((ROOT, CUT)), "{site:?}");
        assert_eq!(graftyard_git::tiers::fork(core), None, "{site:?} has no fork row");
        assert_eq!(graftyard_git::tiers::network(core, REPO), NetworkId::of_root(REPO));
        assert!(created(core).is_some(), "{site:?} has the Created row");
        for (name, oid) in fork_refs() {
            assert_eq!(scratch.get(&name), Some(oid), "{site:?} reads {name:?}");
        }
    }
    assert_eq!(g.lifecycle(op), Ok(LifecycleOut { changed: false }), "a re-sent first touch");
}

#[test]
fn a_detached_first_touch_is_refused_off_its_rules() {
    let mut g = G::with_reads(detach_reads());
    assert_eq!(g.lifecycle(detach_op(fork_refs(), None)), Err(LifecycleErr::Invalid), "refs without their pack");
    assert_eq!(g.lifecycle(detach_op(Vec::new(), Some(copied()))), Err(LifecycleErr::Invalid), "a pack without refs");
    let LifecycleOp::Detach { settings, name, cut, refs, pack, .. } = detach_op(fork_refs(), Some(copied())) else {
        unreachable!()
    };
    let own = LifecycleOp::Detach { settings, name, parent: REPO, cut, refs, pack };
    assert_eq!(g.lifecycle(own), Err(LifecycleErr::Invalid), "a repository is never its own parent");
    g.deps.name(None);
    assert_eq!(g.lifecycle(detach_op(fork_refs(), Some(copied()))), Err(LifecycleErr::NotLive));
    for site in SITES {
        assert_eq!(g.created(site), None);
        assert_eq!(g.settings(site), None);
    }
    // An empty parent detaches with no refs and no pack.
    g.deps.name(Some(RepoEntry::Live { repo: REPO, epoch: NameEpoch(1) }));
    assert_eq!(g.lifecycle(detach_op(Vec::new(), None)), Ok(LifecycleOut { changed: true }));
}

/// `Repo::check` refuses a `Genesis` on the chain's own network in an entry older than 32.58, so a follower never
/// takes a 32.34 `Fork`-shaped entry as a detached fork; the same events at 32.58 record.
#[test]
fn a_genesis_on_its_own_network_records_only_at_32_58() {
    let genesis = || RepoEvent::Genesis {
        owner: OWNER,
        network: NetworkId::of_root(REPO),
        name: RepoName::parse("tool").unwrap(),
        fork_of: Some((ROOT, CUT)),
    };
    let mut g = G::with_reads(detach_reads());
    for (format, ok) in [(REPO_FORMAT_FORKS, false), (REPO_FORMAT_DETACH, true)] {
        let rid = g.rid();
        let r = g.on(SITES[0], |m, now| m.record(now, rid, format, vec![genesis()]));
        g.pass(2_000);
        let recorded =
            g.resolutions.iter().any(|x| matches!(x, Resolution::Recorded { id, result: Ok(_) } if *id == rid));
        assert_eq!(r.is_ok() && recorded, ok, "{format:?}: {r:?}");
        let scratch: RepoScratch<'_> = g.m(SITES[1]).group_fold().fold.scratch();
        assert_eq!(graftyard_git::tiers::detached(scratch.core()).is_some(), ok, "{format:?}");
    }
}

/// Every entry the group committed, its 32.58 entry included, passes a fresh follower's `verify` in order.
#[test]
fn committed_history_with_a_detach_verifies_on_a_fresh_follower() {
    let mut g = G::with_reads(detach_reads());
    g.on(SITES[0], |m, now| m.id_block(now, graftyard_identity::IdBlock::whole(0, 77).unwrap())).unwrap();
    g.pass(2_000);
    assert_eq!(g.lifecycle(detach_op(fork_refs(), Some(copied()))), Ok(LifecycleOut { changed: true }));
    let r = g.issue(open_issue("after the detach"));
    assert!(r.is_ok(), "{r:?}");
    let m = g.m(SITES[0]);
    let reads = detach_reads();
    let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(REPO, OWNER));
    assert_eq!(m.log_base().index.0, 0, "the whole log is in memory");
    let mut detached = 0;
    for (i, e) in m.log().iter().enumerate() {
        let view = graftyard_raft::FoldView {
            fold: &fold.fold,
            id_block: fold.id_block(),
            unapplied: &[],
            index: e.index,
            prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
            boot: m.digests()[0],
            reads: &reads,
            release: config(SITES[1], &reads).release,
        };
        graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("entry {:?}: {r:?}", e.index));
        detached += usize::from(e.format == REPO_FORMAT_DETACH);
        fold.apply(e);
    }
    assert_eq!(detached, 1);
}
