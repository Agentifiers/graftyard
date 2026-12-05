//! `graftyard import ghes <archive>` (`design/SHARED.md`, `rest:migrations`; `build/BUILD-PLAN.md`, M7-WP6): reads a
//! `ghe-migrator` archive (a tar.gz of `<kind>_NNNNNN.json` record files and `repositories/<owner>/<repo>.git`), checks
//! the install's plan against the repository's pack, and writes request files in order. `graftyard import send` signs
//! each with the customer key and commits it through the edge's import route (`send`; `decisions/DECISIONS.md`,
//! "`import-route`"). Each run writes the next stage, from what it is given:
//!
//! 1. `claims.json` while an archive user or org has no account here (`accounts::claims`): one login claim each. The
//!    driver records each answer in the `--claimed` file.
//! 2. `accounts.json` once every account is known and no `--repo` is given (`accounts::accounts_requests`): the new
//!    accounts, their emails and SSH and GPG keys, org memberships, and last the repository's create, whose answer is
//!    the next run's `--repo`. A repository that already exists refuses its create `Taken` after every account step
//!    committed; its id is then the `--repo`, and an archive whose accounts all exist here skips this stage.
//! 3. With `--repo`: `owner.json`, the owner org's teams and their grants, collaborators, and the `legacy_id` rows for
//!    accounts, teams and the repository (`accounts::owner_requests`), `reissue.json`, each archive user's login,
//!    account and emails for the re-issue notice the operator sends (`accounts::reissue`), then `requests.json`, the
//!    repository's steps (`graftyard_git::migration::plan`), one `RepoCmd::Import` each.
//!
//! The preflight (`design/DESIGN.md`, \"Review resolutions\", CF-ACT-12) refuses before anything is written when the
//! pack, or any of the archive's files, is larger than the plan's request body limit
//! (`graftyard_git::smart::Plan::body_limit`), or a file is larger than `BLOB_MAX`. A pack up to `INLINE_MAX` rides
//! inline in its step; a larger one is written beside the requests and its step names the file, which the import route
//! refuses until a route places packs.
//!
//! Files (F254): each attachment, release asset and LFS object is written once as `blobs/<sha256>` beside the
//! requests. Its step names the blob with its SHA-256 and size and no site, and lists the files in `blob_files`;
//! `import send` places each through the import route first, and the edge sets each `BlobRef`'s `sites` from the
//! buckets that hold it before it commits the step, which `decide` refuses with a blob that names no site.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use graftyard_git::blob::{BLOB_MAX, BlobRef};
use graftyard_git::import::ImportCmd;
use graftyard_git::migration::{self, Accounts, Git, Records};
use graftyard_git::pack::INLINE_MAX;
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_git::repo::{RepoCmd, RepoEvent};
use graftyard_git::smart::Plan;
use graftyard_types::{AccountId, ChainId, DbId, Digest, RepoId, RequestId, SiteSet, Ulid};
use serde_json::{Value, json};
use sha2::Digest as _;

use crate::config::{InstallToml, Res, now, random};

mod accounts;
pub mod send;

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
    /// This install's web host, which imported attachment links name (`migration::plan`).
    pub host: Option<&'a str>,
    /// Refuse the repository's import when the archive lacks a file an attachment names, instead of skipping it.
    pub strict: bool,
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

/// The plan preflight for one archive file: it is placed in one request, so it must fit the plan's body limit and
/// `BLOB_MAX`, the largest blob the edge places without a multipart upload (F256).
pub fn preflight_file(path: &str, bytes: u64, plan: Plan) -> Res<()> {
    let limit = plan.body_limit().min(BLOB_MAX);
    if bytes > limit {
        return Err(format!(
            "{path} is {bytes} bytes, over the {limit}-byte limit for one file on the {plan:?} plan: no multipart \
             upload places a larger file yet (F256); remove it from the archive or import without it"
        ));
    }
    Ok(())
}

/// One archive file: its path in the archive and its bytes.
type Files = BTreeMap<String, Vec<u8>>;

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

/// The archive's record files, its files (`attachments/`, `release_assets/`, and LFS objects under
/// `migration::lfs_dir`) with their bytes, and its repositories' bare git directories unpacked under `scratch`.
fn read_archive(path: &Path, scratch: &Path, source: &str, plan: Plan) -> Res<(Records, Files)> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    let mut records = Records::default();
    let mut files = Files::new();
    let lfs = migration::lfs_dir(source);
    for entry in tar.entries().map_err(|e| format!("{}: {e}", path.display()))? {
        let mut entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
        let name = entry.path().map_err(|e| e.to_string())?.into_owned();
        let parts: Vec<_> = name.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let parts: Vec<&str> = parts.iter().map(String::as_str).filter(|p| *p != ".").collect();
        let joined = parts.join("/");
        let file = entry.header().entry_type().is_file();
        if file && (matches!(parts.as_slice(), ["attachments" | "release_assets", _, ..]) || joined.starts_with(&lfs)) {
            preflight_file(&joined, entry.size(), plan)?;
            let mut body = Vec::new();
            entry.read_to_end(&mut body).map_err(|e| format!("{joined}: {e}"))?;
            files.insert(joined, body);
            continue;
        }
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
    Ok((records, files))
}

/// Each file as a step names it before the driver places it: its SHA-256 and size, and no site.
fn unplaced(files: &Files) -> BTreeMap<String, BlobRef> {
    files
        .iter()
        .map(|(p, b)| {
            let oid = Digest(sha2::Sha256::digest(b).into());
            (p.clone(), BlobRef { oid, bytes: b.len() as u64, sites: SiteSet::default() })
        })
        .collect()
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
    Ok((Git { refs, pack: None, files: BTreeMap::new() }, pack))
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
    let (records, files) = read_archive(o.archive, scratch, o.source, o.plan)?;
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
    // The re-issue notice is the operator's step, not a product email (`design/SHARED.md`, `rest:migrations`).
    let users = accounts::reissue(&records, &ids)?;
    let reissue_path = o.out.join("reissue.json");
    crate::apps::write_requests(&reissue_path, &users)?;
    println!(
        "{}: {} imported users. Send each the re-issue notice: PATs, OAuth grants, webhook and Actions secrets, and \
         runner registrations did not come over",
        reissue_path.display(),
        users.len()
    );
    let accounts = Map(every);
    let placed = (pack.len() > INLINE_MAX).then(|| o.out.join(format!("{}.pack", o.source.replace('/', "_"))));
    if placed.is_none() && !pack.is_empty() {
        git_data.pack = Some(graftyard_git::PackRef::Inline(pack.clone()));
    }
    git_data.files = unplaced(&files);
    let import = Ulid::new(now(), random());
    let p = migration::plan(&records, o.source, repo, import, &accounts, git_data, o.host, ITEMS_PER_STEP)?;
    let skipped: Vec<String> = p.skipped.iter().map(|(path, on)| format!("{path} (named by {on})")).collect();
    if o.strict && !skipped.is_empty() {
        return Err(format!(
            "--strict: the archive holds no file for {} attachments: {}",
            skipped.len(),
            skipped.join(", ")
        ));
    }
    // Each file a step names, once, as `blobs/<sha256>`.
    let blob_dir = o.out.join("blobs");
    let mut blob_bytes = 0u64;
    for b in files.values() {
        let at = blob_dir.join(Digest(sha2::Sha256::digest(b).into()).hex());
        if !at.exists() {
            std::fs::create_dir_all(&blob_dir).map_err(|e| format!("{}: {e}", blob_dir.display()))?;
            std::fs::write(&at, b).map_err(|e| format!("{}: {e}", at.display()))?;
            blob_bytes += b.len() as u64;
        }
    }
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
            let mut blobs: Vec<String> = batch_blobs(&r);
            blobs.sort();
            blobs.dedup();
            if !blobs.is_empty() {
                r["blob_files"] = json!(blobs.iter().map(|h| format!("blobs/{h}")).collect::<Vec<_>>());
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
    if !files.is_empty() {
        println!(
            "{}: {} files ({} release assets, {} attachments, {} LFS objects; {blob_bytes} bytes); {} attachment links \
             rewritten{}. Place each blob a step's blob_files names and set its BlobRef's sites before sending the step",
            blob_dir.display(),
            files.len(),
            p.assets,
            p.attachments,
            p.lfs,
            p.rewritten,
            if o.host.is_some() { "" } else { " (no --host: bodies keep the source's links)" }
        );
    }
    if !skipped.is_empty() {
        println!(
            "{} attachments skipped, their files not in the archive (--strict refuses instead): {}",
            skipped.len(),
            skipped.join(", ")
        );
    }
    if !p.ghosts.is_empty() {
        println!("imported as ghost (no account here): {}", p.ghosts.join(", "));
    }
    if let Some(path) = placed {
        println!("{}: over INLINE_MAX; place it and set the git step's pack before sending it", path.display());
    }
    Ok(())
}

/// The SHA-256s of the blobs a request's step names, in item order.
fn batch_blobs(r: &Value) -> Vec<String> {
    let Ok(RepoCmd::Import(c)) = serde_json::from_value::<RepoCmd>(r["cmd"].clone()) else { return Vec::new() };
    c.batch.items.iter().filter_map(|i| graftyard_git::import::blob_of(&i.event)).map(|b| b.oid.hex()).collect()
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

    /// A tar.gz as `ghe-migrator` writes one: three record files and a bare repository with `main` and a tag. With
    /// `missing`, a second attachment, on a comment, names a file the tar does not hold, as 3 repositories of a real
    /// github.com export do (F253: debruine/30DCC-2022's `data/github`).
    fn archive(dir: &Path, missing: bool) -> PathBuf {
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
            "user": "https://ghes.example.com/alice", "title": "five",
            "body": "see #5 and ![a](https://ghes.example.com/storage/files/9)",
            "created_at": "2019-02-01T00:00:00Z" }]);
        add(&mut t, "./issues_000001.json", issue);
        let att = json!([{ "type": "attachment", "url": "https://ghes.example.com/storage/files/9",
            "issue": format!("{r}/issues/5"), "user": "https://ghes.example.com/alice", "asset_name": "a.png",
            "asset_content_type": "image/png", "asset_url": "tarball://root/attachments/9/a.png",
            "created_at": "2019-02-01T00:00:01Z" }]);
        let mut att = att;
        if missing {
            att.as_array_mut().unwrap().push(json!({ "type": "attachment",
                "url": "https://user-images.githubusercontent.com/2/8a12-94.png",
                "issue_comment": format!("{r}/issues/5#issuecomment-408988228"), "user": "https://ghes.example.com/alice",
                "asset_name": "image.png", "asset_content_type": "image/png",
                "asset_url": "tarball://root/attachments/8a12-94/image.png", "created_at": "2019-02-02T00:00:00Z" }));
        }
        add(&mut t, "./attachments_000001.json", att);
        let mut h = tar::Header::new_gnu();
        h.set_size(5);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, "attachments/9/a.png", b"apng!".as_slice()).unwrap();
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
            archive: &archive(&dir, false),
            source: "octo/tool",
            repo: None,
            plan: Plan::Pro,
            accounts: None,
            claimed: None,
            host: Some("graftyard.test"),
            strict: false,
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
        assert_eq!(read("reissue.json"), [json!({ "login": "alice", "account": 41, "created": false, "emails": [] })]);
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
        // F254: the attachment's bytes as `blobs/<sha256>`, its step names it with no site yet, and the issue's body
        // links this install's address for it.
        let sum = graftyard_types::Digest(sha2::Sha256::digest(b"apng!").into()).hex();
        assert_eq!(std::fs::read(out.join("blobs").join(&sum)).unwrap(), b"apng!");
        let with = v.iter().find(|r| r.get("blob_files").is_some()).expect("a step names the blob");
        assert_eq!(with["blob_files"], json!([format!("blobs/{sum}")]));
        let att = items.iter().find_map(|i| match &i.event {
            RepoEvent::Attachment(a) => Some(a.clone()),
            _ => None,
        });
        let att = att.expect("the attachment");
        assert_eq!((att.blob.bytes, att.blob.sites.is_empty(), &*att.name), (5, true, "a.png"));
        let RepoEvent::IssueOpened { capture, .. } = &issue.event else { unreachable!() };
        assert_eq!(&*capture.body, format!("see #5 and ![a](https://graftyard.test/octo/tool/files/{sum}/a.png)"));
        assert!(!out.join("octo_tool.pack").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A missing attachment file is skipped and named with its record; `--strict` refuses the import instead.
    #[test]
    fn an_attachment_with_no_file_is_skipped_unless_strict() {
        let dir = scratch();
        let accounts = dir.join("accounts.json");
        std::fs::write(&accounts, r#"{"alice": 41, "octo": 40}"#).unwrap();
        let out = dir.join("out");
        let mut o = Opts {
            archive: &archive(&dir, true),
            source: "octo/tool",
            repo: Some(RepoId(DbId(7))),
            plan: Plan::Pro,
            accounts: Some(&accounts),
            claimed: None,
            host: Some("graftyard.test"),
            strict: true,
            config: &dir.join("install.toml"),
            out: &out,
        };
        let e = ghes(&o).unwrap_err();
        assert!(e.contains("attachments/8a12-94/image.png (named by https://ghes.example.com/octo/tool/issues/5#issuecomment-408988228)"), "{e}");
        assert!(!out.join("requests.json").exists(), "--strict writes no steps");
        o.strict = false;
        ghes(&o).unwrap();
        let v: Vec<Value> = serde_json::from_slice(&std::fs::read(out.join("requests.json")).unwrap()).unwrap();
        let names: Vec<String> = v
            .iter()
            .flat_map(|r| match serde_json::from_value::<RepoCmd>(r["cmd"].clone()).unwrap() {
                RepoCmd::Import(c) => c.batch.items,
                _ => panic!("not an import"),
            })
            .filter_map(|i| match i.event {
                RepoEvent::Attachment(a) => Some(a.name.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["a.png"], "the attachment with its file imports, the other is left out");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_preflight_refuses_a_file_over_the_blob_limit_and_takes_one_at_it() {
        assert!(preflight_file("a", BLOB_MAX.min(100_000_000), Plan::Pro).is_ok());
        let e = preflight_file("attachments/x/a.bin", 100_000_001, Plan::Pro).unwrap_err();
        assert!(e.contains("attachments/x/a.bin") && e.contains("F256"), "{e}");
        assert!(preflight_file("a", BLOB_MAX, Plan::Enterprise).is_ok());
        assert!(preflight_file("a", BLOB_MAX + 1, Plan::Enterprise).is_err(), "BLOB_MAX holds on every plan");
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
