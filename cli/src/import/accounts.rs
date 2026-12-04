//! The account side of `graftyard import ghes` (M7-WP6; `design/SHARED.md`, `rest:migrations`;
//! `decisions/DECISIONS.md`, "`import-accounts`"): the archive's users and orgs become accounts, its org memberships
//! `Member` rows, the importing org's teams `ImportTeam`s with their members and grants on the imported repository, its
//! collaborators `Grant`s, its users' emails and SSH and GPG public keys rows on their own chains, and every account,
//! team and repository a `legacy_id` row on the importing owner's `Authz` chain.
//!
//! Two passes, because a login claim assigns the account id (`NamesOp::ClaimLogin`, the signup's commit point):
//!
//! 1. `claims` writes one `ClaimLogin` for each archive user and org whose login has no account here. The driver
//!    commits them and records each answer, `NamesOut::Account(id)`, as `{"login": id}` in the claimed file. A login
//!    already taken here is not claimed: list it with its account in `--accounts`, as `ghe-migrator`'s `map` action does
//!    [doc: GHES 3.17, "Migrating data to GitHub Enterprise Server"], and the import writes nothing to that account but
//!    its `legacy_id` row, a new user's membership, and grants.
//! 2. `requests` writes, for each claimed account, the signup's follow-ups (`graftyard_identity::edge::after_signup`)
//!    and `Open`, then the rows above, in an order where each command's reads are already committed.
//!
//! No secret comes over: the archive carries none that works here, so tokens, OAuth grants, webhook and Actions secrets,
//! and runner registrations are re-issued [inference: SHARED, `rest:migrations`]. `reissue` lists the users the
//! operator sends that notice to.

use std::collections::BTreeMap;

use graftyard_git::issues::MergeMethod;
use graftyard_git::migration::{Records, login_of, repo_of, time};
use graftyard_identity::edge::after_signup;
use graftyard_identity::email::{Address, EmailOp, MAX_ADDRESSES};
use graftyard_identity::finish::Step;
use graftyard_identity::legacy::{LEGACY_ROWS_MAX, LegacyKind, LegacyRow};
use graftyard_identity::{
    AccountKind, AuthzCmd, AuthzOp, IdentityCmd, IdentityOp, Login, NameKey, NamesCmd, NamesOp, OrgRole, RepoName,
    RepoPermission, TokensCmd, TokensOp, UserId, fingerprint_shard, key_fingerprint, name_shard,
};
use graftyard_types::{AccountId, ChainId, CredentialShard, PlacementRecord, RepoId, Timestamp};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Res;

const OPS: CredentialShard = CredentialShard::NONE;

/// Logins to accounts, by `LoginKey` (lowercase).
pub type Logins = BTreeMap<String, AccountId>;

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn list<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v.get(k).and_then(Value::as_array).into_iter().flatten()
}

fn request(kind: &str, chain: ChainId, op: &str, cmd: &impl Serialize, note: &str) -> Value {
    json!({ "kind": format!("graftyard.{kind}.command"), "chain": chain, "op": op, "cmd": cmd, "note": note })
}

fn step_request(s: Step, op: &str, note: &str) -> Value {
    match s {
        Step::Names(chain, cmd) => request("names", chain, op, &cmd, note),
        Step::Identity(chain, cmd) => request("identity", chain, op, &cmd, note),
        _ => unreachable!("a signup's follow-ups are Names and Identity steps"),
    }
}

/// One archive account: a user or an org, by its record's `url` and `login`.
struct Account<'a> {
    url: &'a str,
    login: Login,
    kind: AccountKind,
    record: &'a Value,
}

/// The archive's users, then its orgs. A login that does not parse, or is reserved here, is refused: rename it in the
/// archive first, as `ghe-migrator`'s `rename` action would [inference].
fn accounts(records: &Records) -> Res<Vec<Account<'_>>> {
    let mut out: Vec<Account<'_>> = Vec::new();
    for (kind, file) in [(AccountKind::User, "users"), (AccountKind::Org, "organizations")] {
        for v in records.of(file) {
            let url = s(v, "url").ok_or_else(|| format!("a {file} record has no url"))?;
            let text = s(v, "login").or_else(|| login_of(url)).ok_or_else(|| format!("{url}: no login"))?;
            let login = Login::parse(text).map_err(|_| format!("{url}: {text:?} is not a login here"))?;
            if login.key().is_reserved() {
                return Err(format!("{url}: the login {text:?} is reserved here; rename it in the archive"));
            }
            if out.iter().any(|a| a.login.key() == login.key()) {
                continue;
            }
            out.push(Account { url, login, kind, record: v });
        }
    }
    Ok(out)
}

/// Pass 1: a `ClaimLogin` for each archive account with no account here, users first.
pub fn claims(records: &Records, known: &Logins) -> Res<Vec<Value>> {
    let note = "Commit as the operator on `chain`. Record the answer, `NamesOut::Account(id)`, as {\"login\": id} in the \
                claimed file, then run `graftyard import ghes` with --claimed.";
    Ok(accounts(records)?
        .into_iter()
        .filter(|a| !known.contains_key(a.login.key().as_str()))
        .map(|a| {
            let cmd =
                NamesCmd { cred: OPS, op: NamesOp::ClaimLogin { login: a.login.clone(), kind: a.kind, account: None } };
            let chain = ChainId::Names(name_shard(&NameKey::Login(a.login.key())));
            request("names", chain, &format!("ClaimLogin ({})", a.login.as_str()), &cmd, note)
        })
        .collect())
}

/// GHES's org roles in an archive's `members` [inference: `admin`, `direct_member`, and `billing_manager`, as REST's
/// org membership roles]. A pending membership is not one yet.
fn org_role(m: &Value) -> Option<OrgRole> {
    if s(m, "state").is_some_and(|st| st != "active") {
        return None;
    }
    Some(match s(m, "role")? {
        "admin" => OrgRole::Admin,
        "billing_manager" => OrgRole::BillingManager,
        _ => OrgRole::Member,
    })
}

/// A team's or collaborator's access [inference: REST's names, `pull`, `triage`, `push`, `maintain`, `admin`, and the
/// role names `read` and `write`].
fn permission(p: &str) -> Option<RepoPermission> {
    Some(match p {
        "pull" | "read" => RepoPermission::Read,
        "triage" => RepoPermission::Triage,
        "push" | "write" => RepoPermission::Write,
        "maintain" => RepoPermission::Maintain,
        "admin" => RepoPermission::Admin,
        _ => return None,
    })
}

/// What the requests do, for the summary line.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub created: usize,
    pub mapped: usize,
    pub members: usize,
    pub teams: usize,
    pub grants: usize,
    pub ssh_keys: usize,
    pub gpg_keys: usize,
    pub emails: usize,
    pub legacy_rows: usize,
    /// Archive memberships the requests leave out.
    pub omitted: Vec<Omitted>,
    /// Team members the requests name who join only if they are already members of the org here: existing accounts in
    /// a mapped org, whose membership the import does not change (`ImportTeam` leaves out a user who is not a member).
    pub unchecked: Vec<Omitted>,
}

/// An archive membership, for the report: the org or team, the user's login, and why it is listed.
#[derive(Debug, PartialEq)]
pub struct Omitted {
    pub group: String,
    pub login: String,
    pub why: String,
}

/// The report line for `rows`, which names each pair and counts them; `None` when there are none.
pub fn report(title: &str, rows: &[Omitted]) -> Option<String> {
    let pairs: Vec<String> = rows.iter().map(|o| format!("{}: {} ({})", o.group, o.login, o.why)).collect();
    (!pairs.is_empty()).then(|| format!("{title} ({}): {}", pairs.len(), pairs.join(", ")))
}

fn omit(rows: &mut Vec<Omitted>, group: &str, user: Option<&str>, why: impl Into<String>) {
    let login = user.map(|u| login_of(u).unwrap_or(u)).unwrap_or("(no user)");
    rows.push(Omitted { group: group.into(), login: login.into(), why: why.into() });
}

const NOTE: &str = "Commit as the operator on `chain`, in this file's order: each command reads only what the ones \
                    before it committed.";

/// Whether the accounts stage makes archive member record `m` a member of `org`, and with which role; else why not. A
/// mapped org gains only users the import created, so an existing account's membership there is unchanged.
fn membership(ids: &Ids<'_>, org: &Account<'_>, m: &Value) -> Result<(AccountId, OrgRole), String> {
    let user = s(m, "user");
    let uid = user.and_then(|u| ids.url(u)).ok_or("not a user of the archive")?;
    let Some(role) = org_role(m) else {
        return Err(s(m, "state").filter(|st| *st != "active").map_or("no role".into(), |st| format!("{st} member")));
    };
    if !ids.is_new(org.login.as_str()) && !user.and_then(login_of).is_some_and(|u| ids.is_new(u)) {
        return Err("an existing account in a mapped org: its membership here is unchanged".into());
    }
    Ok((uid, role))
}

/// Every archive account's id: `claimed` (created by this import) or `known` (here before it).
pub struct Ids<'a> {
    pub known: &'a Logins,
    pub claimed: &'a Logins,
}

impl Ids<'_> {
    pub fn of(&self, login: &str) -> Option<AccountId> {
        let k = login.to_ascii_lowercase();
        self.claimed.get(&k).or_else(|| self.known.get(&k)).copied()
    }
    fn url(&self, url: &str) -> Option<AccountId> {
        login_of(url).and_then(|l| self.of(l))
    }
    fn is_new(&self, login: &str) -> bool {
        self.claimed.contains_key(&login.to_ascii_lowercase())
    }
}

/// The signup step's op name, for the request's `op`.
fn step_op(s: &Step) -> &'static str {
    match s {
        Step::Names(_, NamesCmd { op: NamesOp::SetAccountLogin { .. }, .. }) => "SetAccountLogin",
        Step::Names(_, NamesCmd { op: NamesOp::PutAccount { .. }, .. }) => "PutAccount",
        Step::Names(_, NamesCmd { op: NamesOp::InitPlacement { .. }, .. }) => "InitPlacement",
        Step::Identity(..) => "Create",
        _ => "Step",
    }
}

/// Pass 2: each claimed account's signup follow-ups, `Open`, a new user's emails and SSH and GPG keys, and org
/// memberships, and last the repository's create on its owner's chain (`CreateRepoWith`, the archive's settings): its
/// answer, `AuthzOut::Repo { repo }`, is the id pass 3 takes, and the `Audit` consumer finishes the create's
/// follow-ups. `default` is the install account's placement record, which a new owner copies.
pub fn accounts_requests(
    records: &Records,
    source: &str,
    ids: &Ids<'_>,
    default: Option<&PlacementRecord>,
    now: Timestamp,
) -> Res<(Vec<Value>, Summary)> {
    let all = accounts(records)?;
    let mut out = Vec::new();
    let mut sum = Summary::default();
    for a in &all {
        let Some(id) = ids.of(a.login.as_str()) else {
            return Err(format!("{} has no account: claim it (pass 1) or map it in --accounts", a.login.as_str()));
        };
        if !ids.is_new(a.login.as_str()) {
            sum.mapped += 1;
            continue;
        }
        sum.created += 1;
        let default = default.ok_or("install.toml has no default placement: run `graftyard placement set default`")?;
        let created = time(a.record, "created_at")?.unwrap_or(now);
        let l = a.login.as_str();
        for st in after_signup(id, &a.login, a.kind, created, default) {
            let op = format!("{} ({l})", step_op(&st));
            out.push(step_request(st, &op, NOTE));
        }
        let open = AuthzCmd { cred: OPS, op: AuthzOp::Open { kind: a.kind, enterprise: None } };
        out.push(request("authz", ChainId::Authz(id), &format!("Open ({l})"), &open, NOTE));
        if a.kind != AccountKind::User {
            continue;
        }
        let mut on_identity = |op: IdentityOp, name: &str| {
            let cmd = IdentityCmd { cred: OPS, op };
            out.push(request("identity", ChainId::Identity(id), &format!("{name} ({l})"), &cmd, NOTE));
        };
        let emails = list(a.record, "emails").filter_map(|e| s(e, "address").and_then(Address::parse));
        for addr in emails.take(MAX_ADDRESSES) {
            on_identity(IdentityOp::Email(EmailOp::Add(addr)), "Email");
            sum.emails += 1;
        }
        // `gpg_keys: [{name, raw_key}]` as REST names them [inference: F253].
        for k in list(a.record, "gpg_keys") {
            let armored = s(k, "raw_key").unwrap_or_default();
            let name = s(k, "name").unwrap_or("imported");
            on_identity(IdentityOp::ImportGpg { name: name.into(), armored: armored.into() }, "ImportGpg");
            sum.gpg_keys += 1;
        }
        // `public_keys: [{title, key}]` as REST names them [inference: F253]: the `Tokens` row, the commit point, then
        // the key's listing with its text.
        for k in list(a.record, "public_keys") {
            let text = s(k, "key").unwrap_or_default();
            let key: String = text.split_ascii_whitespace().take(2).collect::<Vec<_>>().join(" ");
            let fp = key_fingerprint(&key).ok_or_else(|| format!("{}: a public key does not parse", a.url))?;
            let add = TokensCmd { cred: OPS, op: TokensOp::AddSshKey { fingerprint: fp, account: id, repo: None } };
            out.push(request(
                "tokens",
                ChainId::Tokens(fingerprint_shard(&fp)),
                &format!("AddSshKey ({l})"),
                &add,
                NOTE,
            ));
            let title = s(k, "title").unwrap_or("imported").into();
            let cmd = IdentityCmd { cred: OPS, op: IdentityOp::AddKey { fingerprint: fp, key: key.into(), title } };
            out.push(request("identity", ChainId::Identity(id), &format!("AddKey ({l})"), &cmd, NOTE));
            sum.ssh_keys += 1;
        }
    }
    // Org memberships: every member of an org the import created; of a mapped org, only users the import created, so
    // no existing member's role changes. Every membership left out is in the report.
    for a in all.iter().filter(|a| a.kind == AccountKind::Org) {
        let org = ids.of(a.login.as_str()).expect("checked above");
        for m in list(a.record, "members") {
            let (uid, role) = match membership(ids, a, m) {
                Ok(j) => j,
                Err(why) => {
                    omit(&mut sum.omitted, a.login.as_str(), s(m, "user"), why);
                    continue;
                }
            };
            let cmd = AuthzCmd { cred: OPS, op: AuthzOp::SetMember { user: UserId(uid), role: Some(role) } };
            out.push(request("authz", ChainId::Authz(org), &format!("SetMember ({})", a.login.as_str()), &cmd, NOTE));
            sum.members += 1;
        }
    }
    let r = graftyard_git::migration::repository(records, source)?;
    let owner = owner(records, source, ids)?;
    let mut settings = graftyard_git::migration::settings(r)?;
    settings.owner = owner;
    settings.merge_methods = [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase].into_iter().collect();
    let name = source.split('/').nth(1).unwrap_or_default();
    let name = RepoName::parse(name).map_err(|_| format!("{source}: {name:?} is not a repository name here"))?;
    let init = serde_json::to_string(&settings).expect("json");
    let cmd = AuthzCmd { cred: OPS, op: AuthzOp::CreateRepoWith { name, init: init.into() } };
    let note = "Commit as the operator; its answer, `AuthzOut::Repo { repo }`, is the --repo of the next run. The \
                `Audit` consumer finishes the create's `RepoOwner` and first settings.";
    out.push(request("authz", ChainId::Authz(owner), &format!("CreateRepoWith ({source})"), &cmd, note));
    Ok((out, sum))
}

/// The repository's owner: its record's `owner`, else the first part of `source`.
fn owner(records: &Records, source: &str, ids: &Ids<'_>) -> Res<AccountId> {
    let r = graftyard_git::migration::repository(records, source)?;
    let login = s(r, "owner").and_then(login_of).or_else(|| source.split('/').next()).unwrap_or_default();
    ids.of(login).ok_or_else(|| format!("the repository's owner {login} has no account"))
}

/// The re-issue list (`design/SHARED.md`, `rest:migrations`): each archive user with their login and account here,
/// whether the import created the account or mapped it to one that existed, and their archive emails, which the
/// operator sends the re-issue notice to. Nothing in it is a secret.
pub fn reissue(records: &Records, ids: &Ids<'_>) -> Res<Vec<Value>> {
    let mut out = Vec::new();
    for a in accounts(records)?.iter().filter(|a| a.kind == AccountKind::User) {
        let l = a.login.as_str();
        let emails: Vec<String> = list(a.record, "emails")
            .filter_map(|e| s(e, "address").and_then(Address::parse))
            .map(|e| e.as_str().into())
            .collect();
        out.push(json!({ "login": l, "account": ids.of(l), "created": ids.is_new(l), "emails": emails }));
    }
    Ok(out)
}

/// Pass 3, on the repository's owner's chain once `repo` is `Live` there: the owner org's teams with their members and
/// their grants on `repo`, the repository's collaborators, and the `legacy_id` rows for every account and the
/// repository (each team's is in its `ImportTeam`).
pub fn owner_requests(records: &Records, source: &str, repo: RepoId, ids: &Ids<'_>) -> Res<(Vec<Value>, Summary)> {
    let all = accounts(records)?;
    let r = graftyard_git::migration::repository(records, source)?;
    let owner = owner(records, source, ids)?;
    let owner_login = all.iter().find(|a| ids.of(a.login.as_str()) == Some(owner));
    let org_login = owner_login.filter(|a| a.kind == AccountKind::Org).map(|a| a.login.key());
    let mut out = Vec::new();
    let mut sum = Summary::default();
    let mut on_owner = |op: AuthzOp, name: String| {
        out.push(request("authz", ChainId::Authz(owner), &name, &AuthzCmd { cred: OPS, op }, NOTE));
    };
    for t in records.of("teams") {
        let org = s(t, "organization").and_then(login_of).map(str::to_ascii_lowercase);
        if org.is_none() || org.as_deref() != org_login.as_ref().map(|k| k.as_str()) {
            continue;
        }
        let url = s(t, "url").ok_or("a team record has no url")?;
        let name = s(t, "name").unwrap_or_else(|| url.rsplit('/').next().unwrap_or("team"));
        // A team member must be an org member (GitHub's rule, and `ImportTeam` leaves anyone else out), so a member
        // the accounts stage did not make one is left out here and named in the report.
        let org = owner_login.expect("the owner org's teams");
        let mut members = Vec::new();
        for m in list(t, "members") {
            let user = s(m, "user");
            let login = user.and_then(login_of).unwrap_or_default();
            let row = list(org.record, "members")
                .find(|o| s(o, "user").and_then(login_of).is_some_and(|l| l.eq_ignore_ascii_case(login)));
            let Some(uid) = user.and_then(|u| ids.url(u)) else {
                omit(&mut sum.omitted, name, user, "not a user of the archive");
                continue;
            };
            let Some(row) = row else {
                omit(&mut sum.omitted, name, user, "not a member of the org in the archive");
                continue;
            };
            match membership(ids, org, row) {
                Ok(_) => {}
                Err(why) if org_role(row).is_some() => omit(&mut sum.unchecked, name, user, why),
                Err(why) => {
                    omit(&mut sum.omitted, name, user, format!("not an org member here: {why}"));
                    continue;
                }
            }
            members.push(UserId(uid));
        }
        let grants: Vec<(RepoId, RepoPermission)> = list(t, "permissions")
            .filter(|p| s(p, "repository").and_then(repo_of).as_deref() == Some(source))
            .filter_map(|p| permission(s(p, "access")?))
            .map(|p| (repo, p))
            .collect();
        sum.grants += grants.len();
        sum.teams += 1;
        on_owner(
            AuthzOp::ImportTeam { url: url.into(), name: name.into(), members, grants },
            format!("ImportTeam ({name})"),
        );
    }
    // The repository's collaborators [inference: `collaborators: [{user, permission}]`, F253].
    for c in list(r, "collaborators") {
        let (Some(uid), Some(p)) = (s(c, "user").and_then(|u| ids.url(u)), s(c, "permission").and_then(permission))
        else {
            continue;
        };
        on_owner(AuthzOp::SetGrant { repo, user: UserId(uid), permission: Some(p) }, "SetGrant".into());
        sum.grants += 1;
    }
    let repo_url = s(r, "url").ok_or("the repository record has no url")?;
    let mut rows: Vec<LegacyRow> = all
        .iter()
        .filter_map(|a| {
            Some(LegacyRow { kind: LegacyKind::Account, url: a.url.into(), id: ids.of(a.login.as_str())?.0 })
        })
        .collect();
    rows.push(LegacyRow { kind: LegacyKind::Repo, url: repo_url.into(), id: repo.0 });
    sum.legacy_rows = rows.len() + sum.teams;
    for chunk in rows.chunks(LEGACY_ROWS_MAX) {
        on_owner(AuthzOp::Legacy { rows: chunk.to_vec() }, "Legacy".into());
    }
    Ok((out, sum))
}

#[cfg(test)]
mod tests {
    //! The whole archive through every stage's request files, each command decided as its chain's leader decides it
    //! and applied to that chain's fold, with every `deps` chain read from the folds so far, as a leader reads them
    //! through `fresh`. A command a leader would refuse fails the test.

    use std::collections::BTreeMap;

    use graftyard_identity::{
        AuthzFold, AuthzOut, AuthzRead as _, IdBlock, IdentityDep, IdentityFold, NamesFold, NamesOut, NamesRead as _,
        TeamId, TokensFold, TokensRead as _,
    };
    use graftyard_raft::{Command, Fold, Scratch as _};
    use graftyard_types::{DbId, NameShard, PlacementName, SiteId, TokenShard};

    use super::*;

    const HOST: &str = "ghes.example.com";
    const SRC: &str = "octo/tool";
    const MONA: &str = include_str!("../../../crates/identity/tests/fixtures/gpg-mona.asc");

    fn u(login: &str) -> String {
        format!("https://{HOST}/{login}")
    }

    fn ed25519(seed: u8) -> String {
        use base64::Engine as _;
        let mut blob = Vec::new();
        for part in [&b"ssh-ed25519"[..], &[seed; 32][..]] {
            blob.extend_from_slice(&(part.len() as u32).to_be_bytes());
            blob.extend_from_slice(part);
        }
        format!("ssh-ed25519 {} mona@laptop", base64::engine::general_purpose::STANDARD.encode(blob))
    }

    /// Users `mona` (new, with an email, an SSH key and a GPG key), `devon` (new) and `hubot` (here already, as
    /// `Hubot`); org `octo` (new) with mona an admin, devon a member, hubot a member and a pending `pat`; teams `core`
    /// (write on the repository, mona, devon and pat) and `docs` (read on another repository only); and collaborator
    /// `hubot` with triage.
    fn archive() -> Records {
        let mut a = Records::default();
        let mut file = |name: &str, v: Value| a.add_file(name, v.to_string().as_bytes()).unwrap().unwrap();
        file(
            "users_000001.json",
            json!([
                { "type": "user", "url": u("mona"), "login": "mona", "name": "Mona", "created_at": "2018-01-02T03:04:05Z",
                  "emails": [{ "address": "Mona@Example.com", "primary": true }, { "address": "not an address" }],
                  "public_keys": [{ "title": "laptop", "key": ed25519(5) }],
                  "gpg_keys": [{ "name": "signing", "raw_key": MONA }] },
                { "type": "user", "url": u("devon"), "login": "devon", "emails": [] },
                { "type": "user", "url": u("Hubot"), "login": "Hubot" },
                { "type": "user", "url": u("pat"), "login": "pat" },
            ]),
        );
        file(
            "organizations_000001.json",
            json!([{ "type": "organization", "url": u("octo"), "login": "octo", "name": "Octo",
              "members": [{ "user": u("mona"), "role": "admin", "state": "active" },
                          { "user": u("devon"), "role": "direct_member", "state": "active" },
                          { "user": u("hubot"), "role": "direct_member", "state": "active" },
                          { "user": u("pat"), "role": "direct_member", "state": "pending" }] }]),
        );
        let repo = format!("https://{HOST}/{SRC}");
        file(
            "repositories_000001.json",
            json!([{ "type": "repository", "url": repo, "owner": u("octo"), "name": "tool", "default_branch": "main",
              "private": true, "description": "imported", "created_at": "2019-01-02T03:04:05Z",
              "collaborators": [{ "user": u("hubot"), "permission": "triage" }] }]),
        );
        file(
            "teams_000001.json",
            json!([
                { "type": "team", "url": format!("https://{HOST}/orgs/octo/teams/core"), "organization": u("octo"),
                  "name": "Core", "permissions": [{ "repository": repo, "access": "push" }],
                  "members": [{ "user": u("mona"), "role": "maintainer" }, { "user": u("devon"), "role": "member" },
                              { "user": u("pat"), "role": "member" }] },
                { "type": "team", "url": format!("https://{HOST}/orgs/octo/teams/docs"), "organization": u("octo"),
                  "name": "Docs", "permissions": [{ "repository": format!("https://{HOST}/octo/other"), "access": "pull" }],
                  "members": [{ "user": u("devon"), "role": "member" }] },
            ]),
        );
        a
    }

    /// Every chain's fold, each holding an id block where it assigns ids, as `Ids` leases them.
    #[derive(Default)]
    struct Chains {
        names: BTreeMap<NameShard, NamesFold>,
        tokens: BTreeMap<TokenShard, TokensFold>,
        authz: BTreeMap<AccountId, AuthzFold>,
        identity: BTreeMap<AccountId, IdentityFold>,
    }

    impl Chains {
        fn names(&mut self, s: NameShard) -> &mut NamesFold {
            self.names.entry(s).or_insert_with(|| {
                let mut f = NamesFold::new(s);
                f.apply_id_block(IdBlock::whole(0, 10 + u32::from(s.0)).unwrap());
                f
            })
        }
        fn authz(&mut self, a: AccountId) -> &mut AuthzFold {
            self.authz.entry(a).or_insert_with(|| {
                let mut f = AuthzFold::new(a);
                f.apply_id_block(IdBlock::whole(1, (a.0.0 % 100_000) as u32).unwrap());
                f
            })
        }
        fn dep(&mut self, c: ChainId) -> (ChainId, IdentityDep) {
            let d = match c {
                ChainId::Names(s) => IdentityDep::Names(self.names(s).clone()),
                ChainId::Authz(a) => IdentityDep::Authz(self.authz(a).clone()),
                ChainId::Tokens(s) => {
                    IdentityDep::Tokens(self.tokens.entry(s).or_insert_with(|| TokensFold::new(s)).clone())
                }
                other => panic!("an unexpected dep {other}"),
            };
            (c, d)
        }

        /// Decides `cmd` on `fold` as its leader does, checks the events as a follower does, and applies them.
        fn decide<C>(fold: &mut C::Fold, cmd: &C, deps: &[(ChainId, IdentityDep)]) -> C::Out
        where
            C: Command<Dep = IdentityDep> + std::fmt::Debug,
            C::Err: std::fmt::Debug,
        {
            let s = fold.scratch();
            let (evs, out) = cmd.decide(&s, deps).unwrap_or_else(|e| panic!("{e:?} for {cmd:?}"));
            drop(s);
            let mut v = fold.scratch();
            for e in &evs {
                v.check(e).unwrap_or_else(|why| panic!("a follower refuses {e:?}: {why}"));
                v.apply(e);
            }
            drop(v);
            for e in &evs {
                fold.apply(e);
            }
            out
        }

        /// Commits one request file's commands in order; each command's answer.
        fn run(&mut self, reqs: &[Value]) -> Vec<Value> {
            let mut outs = Vec::new();
            for r in reqs {
                let chain: ChainId = serde_json::from_value(r["chain"].clone()).unwrap();
                let out = match (r["kind"].as_str().unwrap(), chain) {
                    ("graftyard.names.command", ChainId::Names(s)) => {
                        let cmd: NamesCmd = serde_json::from_value(r["cmd"].clone()).unwrap();
                        assert_eq!(cmd.shard(), Some(s), "{} on its shard", r["op"]);
                        let deps: Vec<_> = cmd.deps(self.names(s)).into_iter().map(|c| self.dep(c)).collect();
                        serde_json::to_value(Self::decide(self.names(s), &cmd, &deps)).unwrap()
                    }
                    ("graftyard.authz.command", ChainId::Authz(a)) => {
                        let cmd: AuthzCmd = serde_json::from_value(r["cmd"].clone()).unwrap();
                        let deps: Vec<_> = cmd.deps(self.authz(a)).into_iter().map(|c| self.dep(c)).collect();
                        serde_json::to_value(Self::decide(self.authz(a), &cmd, &deps)).unwrap()
                    }
                    ("graftyard.identity.command", ChainId::Identity(a)) => {
                        let cmd: IdentityCmd = serde_json::from_value(r["cmd"].clone()).unwrap();
                        let f = self.identity.entry(a).or_insert_with(|| IdentityFold::new(a)).clone();
                        let deps: Vec<_> = cmd.deps(&f).into_iter().map(|c| self.dep(c)).collect();
                        let f = self.identity.get_mut(&a).unwrap();
                        serde_json::to_value(Self::decide(f, &cmd, &deps)).unwrap()
                    }
                    ("graftyard.tokens.command", ChainId::Tokens(s)) => {
                        let cmd: TokensCmd = serde_json::from_value(r["cmd"].clone()).unwrap();
                        assert_eq!(cmd.shard(), s);
                        let f = self.tokens.entry(s).or_insert_with(|| TokensFold::new(s)).clone();
                        let deps: Vec<_> = cmd.deps(&f).into_iter().map(|c| self.dep(c)).collect();
                        let f = self.tokens.get_mut(&s).unwrap();
                        Self::decide(f, &cmd, &deps);
                        Value::Null
                    }
                    (k, c) => panic!("{k} on {c}"),
                };
                outs.push(out);
            }
            outs
        }
    }

    fn placement() -> PlacementRecord {
        PlacementRecord {
            name: PlacementName::Tri,
            sites: [SiteId(0), SiteId(1), SiteId(2)].into_iter().collect(),
            home: SiteId(0),
            generation: 1,
            moving_from: None,
            at: Timestamp(1),
        }
    }

    #[test]
    fn a_whole_archive_s_accounts_teams_keys_and_legacy_rows_commit_in_file_order() {
        let records = archive();
        let mut w = Chains::default();
        // `hubot` is here already as `Hubot`, an org member of nothing: mapped, never created or claimed.
        let hubot = AccountId(DbId(4242));
        let known: Logins = [("hubot".to_owned(), hubot)].into();

        // Stage 1: one claim per account with no account here, users first, none for `hubot`.
        let claims = claims(&records, &known).unwrap();
        let ops: Vec<&str> = claims.iter().map(|r| r["op"].as_str().unwrap()).collect();
        assert_eq!(ops, ["ClaimLogin (mona)", "ClaimLogin (devon)", "ClaimLogin (pat)", "ClaimLogin (octo)"]);
        let mut claimed = Logins::new();
        for (r, out) in claims.iter().zip(w.run(&claims)) {
            let login = r["op"].as_str().unwrap().trim_start_matches("ClaimLogin (").trim_end_matches(')');
            let NamesOut::Account(a) = serde_json::from_value(out).unwrap() else { panic!("an account") };
            claimed.insert(login.to_owned(), a);
        }
        let ids = Ids { known: &known, claimed: &claimed };
        assert!(claims_of(&records, &ids).is_empty(), "every account is known after the claims");

        // Stage 2: the new accounts, keys and memberships, then the repository's create, all committed in order.
        let (reqs, sum) = accounts_requests(&records, SRC, &ids, Some(&placement()), Timestamp(9)).unwrap();
        let outs = w.run(&reqs);
        assert_eq!((sum.created, sum.mapped, sum.emails, sum.ssh_keys, sum.gpg_keys), (4, 1, 1, 1, 1));
        assert_eq!(sum.members, 3, "the pending member is not one");
        let left = |rows: &[Omitted]| rows.iter().map(|o| (o.group.clone(), o.login.clone())).collect::<Vec<_>>();
        assert_eq!(left(&sum.omitted), [("octo".into(), "pat".into())], "the report names the pending member");
        assert_eq!(
            report("left out", &sum.omitted).as_deref(),
            Some("left out (1): octo: pat (pending member)"),
            "named and counted"
        );
        let AuthzOut::Repo { repo, .. } = serde_json::from_value(outs.last().unwrap().clone()).unwrap() else {
            panic!("the create answers the repository")
        };
        let (mona, devon, octo) = (claimed["mona"], claimed["devon"], claimed["octo"]);
        // Accounts: each login resolves, each owner has a record, and each user's chain was created at its archive time.
        for (login, a) in [("mona", mona), ("devon", devon), ("octo", octo)] {
            let key = Login::parse(login).unwrap().key();
            assert!(w.names(name_shard(&NameKey::Login(key.clone()))).login(&key).is_some(), "{login} claimed");
            let home = w.names(graftyard_identity::account_shard(a)).clone();
            assert!(home.placement(a).is_some() && home.account(a).is_some(), "{login}'s record");
        }
        let id_m = &w.identity[&mona];
        assert_eq!(id_m.created.as_ref().unwrap().created, Timestamp(1_514_862_245_000));
        assert!(!w.identity.contains_key(&octo), "an org has no Identity chain");
        // Keys and the email, and nothing that is not a public key.
        let addrs: Vec<&str> = id_m.email().addresses.keys().map(|a| a.as_str()).collect();
        assert_eq!(addrs, ["mona@example.com"]);
        assert_eq!(&*id_m.gpg().keys[&0x67963F9E586A0DDA].armored, MONA);
        let fp = key_fingerprint(ed25519(5).rsplit_once(' ').unwrap().0).unwrap();
        assert_eq!(id_m.more.key_text.get(&fp).map(|k| &**k), Some(ed25519(5).rsplit_once(' ').unwrap().0));
        assert_eq!(w.tokens[&fingerprint_shard(&fp)].ssh_key(&fp).map(|r| r.account), Some(mona));
        let text = serde_json::to_string(&reqs).unwrap();
        assert!(!text.contains("mona@laptop"), "the key's comment is dropped");
        // Memberships on the new org.
        let org = w.authz(octo).clone();
        assert_eq!(org.role(UserId(mona)), Some(OrgRole::Admin));
        assert_eq!(org.role(UserId(devon)), Some(OrgRole::Member));
        assert_eq!(org.role(UserId(hubot)), Some(OrgRole::Member));
        assert_eq!(org.role(UserId(claimed["pat"])), None);

        // Stage 3: teams, the collaborator, and every legacy_id row.
        let (reqs, sum) = owner_requests(&records, SRC, repo, &ids).unwrap();
        w.run(&reqs);
        assert_eq!((sum.teams, sum.grants, sum.legacy_rows), (2, 2, 8));
        // The re-issue list: every user, created or mapped, with the address the notice goes to.
        let users = reissue(&records, &ids).unwrap();
        let row = |l: &str| users.iter().find(|u| u["login"] == l).cloned().unwrap();
        assert_eq!(users.len(), 4, "users only, not the org");
        assert_eq!(
            row("mona"),
            json!({ "login": "mona", "account": mona.0.0, "created": true, "emails": ["mona@example.com"] })
        );
        assert_eq!((row("Hubot")["account"].clone(), row("Hubot")["created"].clone()), (json!(4242), json!(false)));
        assert_eq!(left(&sum.omitted), [("Core".into(), "pat".into())], "the report names the team member left out");
        assert!(sum.omitted[0].why.contains("pending member"), "{:?}", sum.omitted);
        assert!(sum.unchecked.is_empty(), "every member of a new org is decided here");
        let team_ops: Vec<&Value> = reqs.iter().filter(|r| r["op"] == "ImportTeam (Core)").collect();
        let pat = serde_json::to_value(UserId(claimed["pat"])).unwrap();
        assert!(!team_ops[0]["cmd"]["op"]["ImportTeam"]["members"].as_array().unwrap().contains(&pat), "not sent");
        let org = w.authz(octo).clone();
        let l = org.legacy();
        for (login, a) in [("mona", mona), ("devon", devon), ("Hubot", hubot), ("pat", claimed["pat"]), ("octo", octo)]
        {
            assert_eq!(l.get(LegacyKind::Account, &u(login)), Some(a.0), "{login}'s legacy_id");
        }
        assert_eq!(l.get(LegacyKind::Repo, &format!("https://{HOST}/{SRC}")), Some(repo.0));
        let core = TeamId(l.get(LegacyKind::Team, &format!("https://{HOST}/orgs/octo/teams/core")).unwrap());
        let docs = TeamId(l.get(LegacyKind::Team, &format!("https://{HOST}/orgs/octo/teams/docs")).unwrap());
        let teams = &org.org().teams;
        assert_eq!((&*teams[&core].name, teams[&core].members.len()), ("Core", 2));
        assert!(teams[&core].members.contains(&UserId(mona)) && teams[&core].members.contains(&UserId(devon)));
        assert_eq!(org.org().team_grants.get(&(repo, core)), Some(&RepoPermission::Write));
        assert_eq!(org.org().team_grants.get(&(repo, docs)), None, "docs has no grant on this repository");
        assert_eq!(org.grant(repo, UserId(hubot)), Some(RepoPermission::Triage));

        // A re-run of stage 3, as a driver that lost its place would send it, changes nothing.
        let before = w.authz(octo).clone();
        w.run(&owner_requests(&records, SRC, repo, &ids).unwrap().0);
        assert_eq!(*w.authz(octo), before, "stage 3 sent twice");
        // The mapped account got nothing but its legacy_id row, its membership and its grant: no chain of its own.
        assert!(!w.identity.contains_key(&hubot) && !w.authz.contains_key(&hubot));
    }

    fn claims_of(records: &Records, ids: &Ids<'_>) -> Vec<Value> {
        let every: Logins = ids.known.iter().chain(ids.claimed).map(|(l, a)| (l.clone(), *a)).collect();
        claims(records, &every).unwrap()
    }
}
