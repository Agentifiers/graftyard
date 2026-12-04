//! `graftyard import ghes <archive>` (`design/SHARED.md`, `rest:migrations`; `build/BUILD-PLAN.md`, M7-WP6): reads a
//! `ghe-migrator` archive (a tar.gz of `<kind>_NNNNNN.json` record files and `repositories/<owner>/<repo>.git`), checks
//! the install's plan against the repository's pack, and writes request files in order. No operator route sends these
//! commands yet (`decisions/OPEN-QUESTIONS.md`, R14), so a driver posts them as M1 posts the `Names` and `Authz`
//! requests `placement set` and `apps init` write. Each run writes the next stage, from what it is given:
//!
//! 1. `claims.json` while an archive user or org has no account here (`accounts::claims`): one login claim each. The
//!    driver records each answer in the `--claimed` file.
//! 2. `accounts.json` once every account is known and no `--repo` is given (`accounts::accounts_requests`): the new
//!    accounts, their emails and SSH and GPG keys, org memberships, and last the repository's create, whose answer is
//!    the next run's `--repo`. A repository that already exists refuses its create `Taken` after every account step
//!    committed; its id is then the `--repo`, and an archive whose accounts all exist here skips this stage.
//! 3. With `--repo`: `owner.json`, the owner org's teams and their grants, collaborators, and the `legacy_id` rows for
//!    accounts, teams and the repository (`accounts::owner_requests`), then `requests.json`, the repository's steps
//!    (`graftyard_git::migration::plan`), one `RepoCmd::Import` each.
//!
//! The preflight (`design/DESIGN.md`, \"Review resolutions\", CF-ACT-12) refuses before anything is written when the
//! pack is larger than the plan's request body limit (`graftyard_git::smart::Plan::body_limit`). A pack up to
//! `INLINE_MAX` rides inline in its step; a larger one is written beside the requests for the driver to place, and its
//! step names the file.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use graftyard_git::import::ImportCmd;
use graftyard_git::migration::{self, Accounts, Git, Records};
use graftyard_git::pack::INLINE_MAX;
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_git::repo::{RepoCmd, RepoEvent};
use graftyard_git::smart::Plan;
use graftyard_types::{AccountId, ChainId, DbId, RepoId, RequestId, Ulid};
use serde_json::{Value, json};

use crate::config::{InstallToml, Res, now, random};

mod accounts;

/// Items to a step: well under `IMPORT_ITEMS_MAX`, so a step of long bodies stays inside `COMMAND_MAX` [guess].
const ITEMS_PER_STEP: usize = 64;

pub struct Opts<'a> {
    pub archive: &'a Path,
    /// `owner/name` in the archive.
    pub source: &'a str,
    /// The repository's id here, once it is `Live` on its owner's chain (stage 3).
    pub repo: Option<RepoId>,
    pub plan: Plan,
    /// `{"login": account id}` for the archive's users and orgs that had accounts here before the import (`map`).
    pub accounts: Option<&'a Path>,
    /// `{"login": account id}` for the ones stage 1's claims created.
    pub claimed: Option<&'a Path>,
    /// install.toml, whose default placement record a new account copies (stage 2).
    pub config: &'a Path,
    pub out: &'a Path,
}

pub fn parse_plan(s: &str) -> Res<Plan> {
    match s {
        "pro" => Ok(Plan::Pro),
        "business" => Ok(Plan::Business),
        "enterprise" => Ok(Plan::Enterprise),
        _ => Err(format!("--plan {s:?}: pro, business or enterprise")),
    }
}

/// The plan preflight: the pack must fit in one request on the install's plan.
pub fn preflight(pack_bytes: u64, plan: Plan) -> Res<()> {
    let limit = plan.body_limit();
    if pack_bytes > limit {
        return Err(format!(
            "the repository's pack is {pack_bytes} bytes, over the {plan:?} plan's {limit}-byte request limit: import on \
             a larger plan (Enterprise takes up to 5 GB) or split the repository's history"
        ));
    }
    Ok(())
}

/// Accounts by lowercase login.
struct Map(BTreeMap<String, AccountId>);

impl Accounts for Map {
    fn account(&self, login: &str) -> Option<AccountId> {
        self.0.get(&login.to_ascii_lowercase()).copied()
    }
    fn login(&self, id: AccountId) -> Option<String> {
        self.0.iter().find(|(_, a)| **a == id).map(|(l, _)| l.clone())
    }
}

/// The archive's record files, and its repositories' bare git directories unpacked under `scratch`.
fn read_archive(path: &Path, scratch: &Path) -> Res<Records> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    let mut records = Records::default();
    for entry in tar.entries().map_err(|e| format!("{}: {e}", path.display()))? {
        let mut entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
        let name = entry.path().map_err(|e| e.to_string())?.into_owned();
        let parts: Vec<_> = name.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).filter(|p| *p != ".").collect();
        match parts.as_slice() {
            ["repositories", ..] => {
                if !entry.unpack_in(scratch).map_err(|e| format!("{}: {e}", name.display()))? {
                    return Err(format!("{}: a path outside the archive", name.display()));
                }
            }
            [file] if file.ends_with(".json") => {
                let mut body = Vec::new();
                entry.read_to_end(&mut body).map_err(|e| format!("{file}: {e}"))?;
                if *file == "schema.json" {
                    let v: Value = serde_json::from_slice(&body).map_err(|e| format!("{file}: {e}"))?;
                    if v["version"].as_str() != Some(migration::SCHEMA_VERSION) {
                        eprintln!(
                            "schema.json says {}, not {}: read as {} [inference]",
                            v["version"],
                            migration::SCHEMA_VERSION,
                            migration::SCHEMA_VERSION
                        );
                    }
                } else if let Some(r) = records.add_file(file, &body) {
                    r?;
                }
            }
            _ => {}
        }
    }
    Ok(records)
}

fn git(dir: &Path, args: &[&str]) -> Res<Vec<u8>> {
    let o = Command::new("git")
        .arg("--git-dir")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !o.status.success() {
        return Err(format!("git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(o.stdout)
}

/// The bundle's branches and tags (`Git::refs`, with no pack yet), and one pack of every object they reach.
fn bundle(dir: &Path) -> Res<(Git, Vec<u8>)> {
    let list = git(dir, &["for-each-ref", "--format=%(objectname) %(refname)", "refs/heads", "refs/tags"])?;
    let mut refs = Vec::new();
    for line in String::from_utf8_lossy(&list).lines() {
        let (o, n) = line.split_once(' ').ok_or_else(|| format!("git for-each-ref: {line:?}"))?;
        let o = ObjectId::parse_hex(o.as_bytes()).ok_or_else(|| format!("{o:?} is not a sha"))?;
        let n = RefName::parse(n.as_bytes()).map_err(|e| format!("{n:?}: {e:?}"))?;
        refs.push((n, o));
    }
    let pack = if refs.is_empty() { Vec::new() } else { git(dir, &["pack-objects", "--all", "--stdout", "-q"])? };
    Ok((Git { refs, pack: None }, pack))
}

fn logins(path: Option<&Path>) -> Res<accounts::Logins> {
    let Some(p) = path else { return Ok(BTreeMap::new()) };
    let text = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let m: BTreeMap<String, i64> = serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(m.into_iter().map(|(l, a)| (l.to_ascii_lowercase(), AccountId(DbId(a)))).collect())
}

pub fn ghes(o: &Opts) -> Res<()> {
    let (known, claimed) = (logins(o.accounts)?, logins(o.claimed)?);
    let scratch = std::env::temp_dir().join(format!("graftyard-import-{}", crate::config::hex(&random::<6>())));
    std::fs::create_dir_all(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let res = run(o, &known, &claimed, &scratch);
    let _ = std::fs::remove_dir_all(&scratch);
    res
}

fn print_omitted(sum: &accounts::Summary) {
    let lines = [
        accounts::report("archive memberships left out", &sum.omitted),
        accounts::report("team members who join only if already org members here", &sum.unchecked),
    ];
    for line in lines.into_iter().flatten() {
        println!("{line}");
    }
}

fn write(o: &Opts, name: &str, requests: &[Value]) -> Res<PathBuf> {
    let path = o.out.join(name);
    crate::apps::write_requests(&path, requests)?;
    Ok(path)
}

fn run(o: &Opts, known: &accounts::Logins, claimed: &accounts::Logins, scratch: &Path) -> Res<()> {
    let records = read_archive(o.archive, scratch)?;
    let bare: PathBuf = scratch.join("repositories").join(format!("{}.git", o.source));
    let (mut git_data, pack) = if bare.is_dir() { bundle(&bare)? } else { (Git::default(), Vec::new()) };
    preflight(pack.len() as u64, o.plan)?;
    migration::repository(&records, o.source)?;
    std::fs::create_dir_all(o.out).map_err(|e| format!("{}: {e}", o.out.display()))?;
    let ids = accounts::Ids { known, claimed };
    let every: accounts::Logins = known.iter().chain(claimed).map(|(l, a)| (l.clone(), *a)).collect();
    let claims = accounts::claims(&records, &every)?;
    if !claims.is_empty() {
        let path = write(o, "claims.json", &claims)?;
        println!(
            "{}: {} login claims for the archive's users and orgs with no account here. Send them, record each answer \
             as {{\"login\": id}} in a file, and run again with --claimed <file>",
            path.display(),
            claims.len()
        );
        return Ok(());
    }
    let Some(repo) = o.repo else {
        let default = InstallToml::load(o.config).ok().and_then(|t| t.default_placement);
        let (reqs, sum) = accounts::accounts_requests(&records, o.source, &ids, default.as_ref(), now())?;
        let path = write(o, "accounts.json", &reqs)?;
        println!(
            "{}: {} requests: {} accounts created ({} mapped), {} emails, {} SSH keys, {} GPG keys, {} org memberships, \
             then the repository's create. Send them in order and run again with --repo <its AuthzOut::Repo id>",
            path.display(),
            reqs.len(),
            sum.created,
            sum.mapped,
            sum.emails,
            sum.ssh_keys,
            sum.gpg_keys,
            sum.members
        );
        print_omitted(&sum);
        return Ok(());
    };
    let (reqs, sum) = accounts::owner_requests(&records, o.source, repo, &ids)?;
    let owner_path = write(o, "owner.json", &reqs)?;
    println!(
        "{}: {} requests: {} teams, {} grants, {} legacy_id rows",
        owner_path.display(),
        reqs.len(),
        sum.teams,
        sum.grants,
        sum.legacy_rows
    );
    print_omitted(&sum);
    let accounts = Map(every);
    let placed = (pack.len() > INLINE_MAX).then(|| o.out.join(format!("{}.pack", o.source.replace('/', "_"))));
    if placed.is_none() && !pack.is_empty() {
        git_data.pack = Some(graftyard_git::PackRef::Inline(pack.clone()));
    }
    let import = Ulid::new(now(), random());
    let p = migration::plan(&records, o.source, repo, import, &accounts, git_data, ITEMS_PER_STEP)?;
    if let Some(path) = &placed {
        std::fs::write(path, &pack).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let chain = ChainId::Repo(repo);
    let total = p.steps.len();
    let requests: Vec<Value> = p
        .steps
        .into_iter()
        .enumerate()
        .map(|(i, batch)| {
            let git_step = batch.items.iter().any(|it| matches!(it.event, RepoEvent::Refs { .. }));
            let cmd = RepoCmd::Import(ImportCmd { batch, request: RequestId(Ulid::new(now(), random())) });
            let mut r = json!({ "kind": "graftyard.repo.command", "chain": chain, "op": "Import", "cmd": cmd,
                "note": format!("import {import} step {} of {total} from {}", i + 1, o.source) });
            if let (true, Some(path)) = (git_step, &placed) {
                r["pack_file"] = json!(path.file_name().unwrap().to_string_lossy());
            }
            r
        })
        .collect();
    let path = write(o, "requests.json", &requests)?;
    println!(
        "{}: {total} steps for repo:{} ({} issues, {} pull requests of which {} merged, {} comments, {} reviews, {} \
         releases, {} hooks); pack {} bytes, within the {:?} plan's {}",
        path.display(),
        repo.0.0,
        p.issues,
        p.pulls,
        p.merged,
        p.comments,
        p.reviews,
        p.releases,
        p.hooks,
        pack.len(),
        o.plan,
        o.plan.body_limit()
    );
    if !p.ghosts.is_empty() {
        println!("imported as ghost (no account here): {}", p.ghosts.join(", "));
    }
    if let Some(path) = placed {
        println!("{}: over INLINE_MAX; place it and set the git step's pack before sending it", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genesis::tests::scratch;

    fn sh(dir: &Path, args: &[&str]) {
        let s = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(s.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&s.stderr));
    }

    fn add(t: &mut tar::Builder<impl std::io::Write>, name: &str, v: Value) {
        let body = v.to_string();
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, name, body.as_bytes()).unwrap();
    }

    /// A tar.gz as `ghe-migrator` writes one: three record files and a bare repository with `main` and a tag.
    fn archive(dir: &Path) -> PathBuf {
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        sh(&work, &["init", "-q", "-b", "main"]);
        std::fs::write(work.join("README"), "hi\n").unwrap();
        sh(&work, &["add", "README"]);
        sh(&work, &["-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "-m", "one"]);
        sh(&work, &["tag", "v1"]);
        let bare = dir.join("tool.git");
        sh(dir, &["clone", "-q", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
        let path = dir.join("archive.tar.gz");
        let gz = flate2::write::GzEncoder::new(std::fs::File::create(&path).unwrap(), flate2::Compression::fast());
        let mut t = tar::Builder::new(gz);
        let r = "https://ghes.example.com/octo/tool";
        add(&mut t, "./schema.json", json!({ "version": "1.0.1" }));
        let repo = json!([{ "type": "repository", "url": r, "name": "tool", "default_branch": "main",
            "created_at": "2019-01-02T03:04:05Z", "private": true }]);
        add(&mut t, "./repositories_000001.json", repo);
        let users = json!([{ "type": "user", "url": "https://ghes.example.com/alice", "login": "alice" }]);
        add(&mut t, "./users_000001.json", users);
        let issue = json!([{ "type": "issue", "url": format!("{r}/issues/5"), "repository": r,
            "user": "https://ghes.example.com/alice", "title": "five", "body": "see #5",
            "created_at": "2019-02-01T00:00:00Z" }]);
        add(&mut t, "./issues_000001.json", issue);
        t.append_dir_all("repositories/octo/tool.git", &bare).unwrap();
        t.into_inner().unwrap().finish().unwrap();
        path
    }

    #[test]
    fn an_archive_becomes_ordered_import_requests_with_the_bundle_inline() {
        let dir = scratch();
        let accounts = dir.join("accounts.json");
        let out = dir.join("out");
        let mut o = Opts {
            archive: &archive(&dir),
            source: "octo/tool",
            repo: None,
            plan: Plan::Pro,
            accounts: None,
            claimed: None,
            config: &dir.join("install.toml"),
            out: &out,
        };
        let read =
            |name: &str| -> Vec<Value> { serde_json::from_slice(&std::fs::read(out.join(name)).unwrap()).unwrap() };
        let ops = |v: &[Value]| v.iter().map(|r| r["op"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        // The stage follows what the run is given: claims while alice has no account, then the accounts stage, which
        // here only creates the repository, then the repository's own steps.
        ghes(&o).unwrap();
        assert_eq!(ops(&read("claims.json")), ["ClaimLogin (alice)"]);
        assert!(!out.join("accounts.json").exists() && !out.join("requests.json").exists());
        std::fs::write(&accounts, r#"{"Alice": 41, "octo": 40}"#).unwrap();
        o.accounts = Some(&accounts);
        ghes(&o).unwrap();
        assert_eq!(ops(&read("accounts.json")), ["CreateRepoWith (octo/tool)"]);
        assert!(!out.join("requests.json").exists());
        o.repo = Some(RepoId(DbId(7)));
        ghes(&o).unwrap();
        assert_eq!(ops(&read("owner.json")), ["Legacy"]);
        let v: Vec<Value> = serde_json::from_slice(&std::fs::read(out.join("requests.json")).unwrap()).unwrap();
        let cmds: Vec<ImportCmd> = v
            .iter()
            .map(|r| {
                assert_eq!(
                    (r["kind"].as_str(), &r["chain"]),
                    (Some("graftyard.repo.command"), &json!(ChainId::Repo(RepoId(DbId(7)))))
                );
                match serde_json::from_value::<RepoCmd>(r["cmd"].clone()).unwrap() {
                    RepoCmd::Import(c) => c,
                    _ => panic!("not an import"),
                }
            })
            .collect();
        use graftyard_git::import::ImportStep::*;
        let steps: Vec<_> = cmds.iter().map(|c| c.batch.step).collect();
        assert_eq!(steps.first(), Some(&Begin));
        assert_eq!(steps.last(), Some(&Finish));
        assert!(cmds.iter().all(|c| c.batch.import == cmds[0].batch.import), "one import");
        let items: Vec<_> = cmds.iter().flat_map(|c| &c.batch.items).collect();
        let refs = items
            .iter()
            .find_map(|i| match &i.event {
                RepoEvent::Refs { updates, pack, .. } => Some((updates.clone(), pack.clone())),
                _ => None,
            })
            .expect("a git step");
        let names: Vec<_> = refs.0.iter().map(|u| String::from_utf8_lossy(u.name.as_bytes()).into_owned()).collect();
        assert_eq!(names, ["refs/heads/main", "refs/tags/v1"]);
        assert!(matches!(refs.1, Some(graftyard_git::PackRef::Inline(ref p)) if p.starts_with(b"PACK")));
        let issue = items.iter().find(|i| matches!(i.event, RepoEvent::IssueOpened { .. })).expect("the issue");
        assert_eq!((issue.legacy, issue.author), (5, Some(AccountId(DbId(41)))));
        assert!(!out.join("octo_tool.pack").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_preflight_refuses_a_pack_over_the_plan_limit_and_takes_one_at_it() {
        assert!(preflight(100_000_000, Plan::Pro).is_ok());
        let e = preflight(100_000_001, Plan::Pro).unwrap_err();
        assert!(e.contains("Pro") && e.contains("100000000"), "{e}");
        assert!(preflight(100_000_001, Plan::Business).is_ok());
        assert!(preflight(200_000_001, Plan::Business).is_err());
        assert!(preflight(4_000_000_000, Plan::Enterprise).is_ok());
    }
}
