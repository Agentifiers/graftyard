//! REST `/migrations` exports (`design/SHARED.md`, `rest:migrations`; M7-WP6 piece 2b; `decisions/DECISIONS.md`,
//! "`rest-migrations`"): each export's one status object and its archive, kept only in the blob store under the owner's
//! prefix (`migration/<owner>/<id>/`), in the owner's home bucket, read and written through the R2 binding. No chain
//! holds a migration: no new chain format and no new `Authz` row.
//!
//! **States.** The exporter writes them, and only it: `pending` when the request creates the export, `exporting` when
//! it starts, then `exported` once the archive is in the bucket, or `failed`. It runs after the reply, in the request's
//! `waitUntil`, which the platform ends 30 s after the reply [doc: `research/cloudflare.md`, "Duration"], so it writes
//! `exported` only within `RUN_MS` of the export's creation. A run that dies past that leaves `pending` or `exporting`;
//! any read after `DEAD_MS` writes `failed` for it, and deletes an archive the dead run may have put, so a crash always
//! ends `failed` and a late run never turns it back to `exported` (`finish` re-reads the status first).
//!
//! **Archive.** A `ghe-migrator` tar.gz (`archive`): `schema.json`, the owner's users, org and teams, each repository's
//! records as `crate::migration::export` writes them (what `graftyard import ghes` reads back), its collaborators, and
//! its git data as a bare repository with one pack and its `.idx` (`crate::pack_idx`), and its files (`export_files`,
//! F254): attachments, release assets and LFS objects, each at the path its record's `asset_url` names. GHES deletes
//! an archive after seven days [doc: GHES 3.22 REST, "Delete an organization migration archive"]; here the first read
//! of its status after `ARCHIVE_MS` deletes it (F294).

use std::collections::BTreeMap;
use std::io::Write;

use graftyard_fold::Read;
use graftyard_identity::{OrgRole, RepoPermission};
use graftyard_types::{AccountId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::blob::BlobRef;
use crate::bucket::{Bucket, StoreError};
use crate::issues::RepoSettings;
use crate::migration::{Accounts, Records, SCHEMA_VERSION};
use crate::refs::{ObjectId, RefName};
use crate::tiers::get_rec;

/// A run writes `exported` only this long after the export's creation: the request's `waitUntil` ends 30 s after the
/// reply, and the reply goes out just after the creation [doc: `research/cloudflare.md`, "Duration"].
pub const RUN_MS: u64 = 25_000;
/// A `pending` or `exporting` status this long after its creation is a dead run's: a read writes `failed` [guess: twice
/// the `waitUntil` window].
pub const DEAD_MS: u64 = 60_000;
/// The largest pack an export holds, whole, in the edge's memory with its index (F293) [guess: a quarter of the
/// isolate's 128 MB].
pub const EXPORT_PACK_MAX: usize = 32 << 20;
/// An archive's life: "Migration archives are automatically deleted after seven days" [doc: GHES 3.22 REST, "Delete
/// an organization migration archive"].
pub const ARCHIVE_MS: u64 = 7 * 24 * 3600 * 1000;
/// A download URL's life, as GHES's archive URL [inference: the artifact URL's minute, `graftyard_actions::artifacts`].
pub const TICKET_MS: u64 = 60_000;

pub fn prefix(owner: AccountId) -> String {
    format!("migration/{}/", owner.0.0)
}
pub fn status_key(owner: AccountId, id: i64) -> String {
    format!("{}{id}/status", prefix(owner))
}
pub fn archive_key(owner: AccountId, id: i64) -> String {
    format!("{}{id}/archive.tar.gz", prefix(owner))
}
pub fn ticket_key(owner: AccountId, id: i64, nonce: &str) -> String {
    format!("{}{id}/ticket-{nonce}", prefix(owner))
}

/// A ticket's name: 32 lower-case hex digits, 128 random bits.
pub fn nonce_ok(n: &str) -> bool {
    n.len() == 32 && n.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Pending,
    Exporting,
    Exported,
    Failed,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Exporting => "exporting",
            State::Exported => "exported",
            State::Failed => "failed",
        }
    }
}

/// Where the archive is: not yet written, in the bucket, or deleted by `DELETE .../archive`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveState {
    #[default]
    None,
    Held {
        bytes: u64,
    },
    Deleted,
}

/// What the start request asked for. `lock_repositories: true` is refused before this exists (F283).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Options {
    pub exclude_metadata: bool,
    pub exclude_git_data: bool,
    pub exclude_attachments: bool,
    pub exclude_releases: bool,
    pub exclude_owner_projects: bool,
    pub org_metadata_only: bool,
    pub exclude: Vec<String>,
    /// `owner/name`, as the request named them.
    pub repositories: Vec<String>,
}

/// Why a start request is refused: GitHub's 422.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// `lock_repositories: true`, which this install does not build (F283): the field and why.
    Lacks(&'static str),
    Invalid(String),
}

/// The start request's body, as GHES 3.22's `start-for-org` and `start-for-authenticated-user` describe it.
pub fn options(body: &Value) -> Result<Options, Refused> {
    let flag = |k: &str| -> Result<bool, Refused> {
        match &body[k] {
            Value::Null => Ok(false),
            Value::Bool(b) => Ok(*b),
            _ => Err(Refused::Invalid(format!("{k} is not a boolean"))),
        }
    };
    if flag("lock_repositories")? {
        return Err(Refused::Lacks("lock_repositories"));
    }
    let strings = |k: &str| -> Result<Vec<String>, Refused> {
        match &body[k] {
            Value::Null => Ok(Vec::new()),
            Value::Array(a) => a
                .iter()
                .map(|v| {
                    v.as_str().map(str::to_owned).ok_or_else(|| Refused::Invalid(format!("{k} holds a non-string")))
                })
                .collect(),
            _ => Err(Refused::Invalid(format!("{k} is not an array"))),
        }
    };
    if !body["repositories"].is_array() {
        return Err(Refused::Invalid("repositories is required".into()));
    }
    let o = Options {
        exclude_metadata: flag("exclude_metadata")?,
        exclude_git_data: flag("exclude_git_data")?,
        exclude_attachments: flag("exclude_attachments")?,
        exclude_releases: flag("exclude_releases")?,
        exclude_owner_projects: flag("exclude_owner_projects")?,
        org_metadata_only: flag("org_metadata_only")?,
        exclude: strings("exclude")?,
        repositories: strings("repositories")?,
    };
    if o.exclude.iter().any(|e| e != "repositories") {
        return Err(Refused::Invalid("exclude takes only \"repositories\"".into()));
    }
    match (o.org_metadata_only, o.repositories.is_empty()) {
        (true, false) => Err(Refused::Invalid("org_metadata_only takes no repositories".into())),
        (false, true) => Err(Refused::Invalid("repositories is empty".into())),
        _ => Ok(o),
    }
}

/// One export's status object: the only record of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub id: i64,
    pub guid: String,
    pub owner: AccountId,
    pub org: bool,
    pub state: State,
    pub options: Options,
    /// Each repository's `minimal-repository` as the start request read it, in the request's order.
    pub repositories: Vec<Value>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archive: ArchiveState,
    pub error: Option<String>,
}

impl Status {
    pub fn new(
        id: i64,
        guid: String,
        owner: AccountId,
        org: bool,
        options: Options,
        repos: Vec<Value>,
        at: Timestamp,
    ) -> Status {
        Status {
            id,
            guid,
            owner,
            org,
            state: State::Pending,
            options,
            repositories: repos,
            created_at: at,
            updated_at: at,
            archive: ArchiveState::None,
            error: None,
        }
    }

    /// Whether the archive URL answers: exported and not deleted.
    pub fn downloadable(&self) -> bool {
        self.state == State::Exported && matches!(self.archive, ArchiveState::Held { .. })
    }
}

/// An id unique per owner and safe in a JavaScript number: the creation's millisecond and three random digits.
pub fn new_id(at: Timestamp, random: u16) -> i64 {
    (at.0 as i64) * 1000 + i64::from(random % 1000)
}

/// A version 4 UUID from 16 random bytes, as GHES's `guid` prints.
pub fn guid(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

async fn put_status<B: Bucket>(b: &B, s: &Status) -> Result<(), StoreError> {
    b.put(&status_key(s.owner, s.id), &serde_json::to_vec(s).expect("json")).await
}

async fn get_status<B: Bucket>(b: &B, owner: AccountId, id: i64) -> Result<Option<Status>, StoreError> {
    match b.get(&status_key(owner, id)).await? {
        Some(v) => serde_json::from_slice(&v).map(Some).map_err(|e| StoreError(format!("migration {id}: {e}"))),
        None => Ok(None),
    }
}

async fn fail<B: Bucket>(b: &B, mut s: Status, why: &str, now: Timestamp) -> Result<Status, StoreError> {
    b.delete(&[archive_key(s.owner, s.id)]).await?;
    s.state = State::Failed;
    s.archive = ArchiveState::None;
    s.error = Some(why.to_owned());
    s.updated_at = now;
    put_status(b, &s).await?;
    Ok(s)
}

/// The start request: the status, `pending`.
pub async fn create<B: Bucket>(b: &B, s: &Status) -> Result<(), StoreError> {
    put_status(b, s).await
}

/// The run's start: `exporting`. `None` when the status is gone or is no longer `pending`.
pub async fn begin<B: Bucket>(b: &B, owner: AccountId, id: i64, now: Timestamp) -> Result<Option<Status>, StoreError> {
    let Some(mut s) = get_status(b, owner, id).await? else { return Ok(None) };
    if s.state != State::Pending {
        return Ok(None);
    }
    s.state = State::Exporting;
    s.updated_at = now;
    put_status(b, &s).await?;
    Ok(Some(s))
}

/// The run's end: the archive put and `exported`, or `failed` with why. A status another read already failed stays
/// failed, and a run past `RUN_MS` fails rather than racing that read.
pub async fn finish<B: Bucket>(
    b: &B,
    owner: AccountId,
    id: i64,
    archive: Result<Vec<u8>, String>,
    now: impl Fn() -> Timestamp,
) -> Result<Option<Status>, StoreError> {
    let Some(s) = get_status(b, owner, id).await? else { return Ok(None) };
    if s.state != State::Exporting {
        return Ok(Some(s));
    }
    let late = |s: &Status, t: Timestamp| t.0 > s.created_at.0 + RUN_MS;
    let bytes = match archive {
        Ok(bytes) if !late(&s, now()) => bytes,
        Ok(_) => return fail(b, s, "the export ran past its window", now()).await.map(Some),
        Err(why) => return fail(b, s, &why, now()).await.map(Some),
    };
    if let Err(e) = b.put(&archive_key(owner, id), &bytes).await {
        return fail(b, s, &format!("the archive's put failed: {e}"), now()).await.map(Some);
    }
    if late(&s, now()) {
        return fail(b, s, "the export ran past its window", now()).await.map(Some);
    }
    let mut s = s;
    s.state = State::Exported;
    s.archive = ArchiveState::Held { bytes: bytes.len() as u64 };
    s.updated_at = now();
    put_status(b, &s).await?;
    Ok(Some(s))
}

/// The status, with a dead run's `pending` or `exporting` written `failed` first, and an archive past `ARCHIVE_MS`
/// deleted, as GHES deletes one after seven days (F294: one no request reads again stays until a list reads it).
pub async fn read<B: Bucket>(b: &B, owner: AccountId, id: i64, now: Timestamp) -> Result<Option<Status>, StoreError> {
    let Some(mut s) = get_status(b, owner, id).await? else { return Ok(None) };
    if matches!(s.state, State::Pending | State::Exporting) && now.0 > s.created_at.0 + DEAD_MS {
        return fail(b, s, "the export stopped before it finished", now).await.map(Some);
    }
    if s.downloadable() && now.0 > s.created_at.0 + ARCHIVE_MS {
        b.delete(&[archive_key(owner, id)]).await?;
        s.archive = ArchiveState::Deleted;
        s.updated_at = now;
        put_status(b, &s).await?;
    }
    Ok(Some(s))
}

/// Every export of `owner`, newest first, each as `read` answers it.
pub async fn list<B: Bucket>(b: &B, owner: AccountId, now: Timestamp) -> Result<Vec<Status>, StoreError> {
    let mut ids: Vec<i64> = b
        .list(&prefix(owner))
        .await?
        .into_iter()
        .filter_map(|o| o.key.strip_prefix(&prefix(owner))?.strip_suffix("/status")?.parse().ok())
        .collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.extend(read(b, owner, id, now).await?);
    }
    Ok(out)
}

/// `DELETE .../archive`: the archive's object deleted, and the status says so. `None` when there is no archive to
/// delete: no such export, not exported, or deleted already.
pub async fn delete_archive<B: Bucket>(
    b: &B,
    owner: AccountId,
    id: i64,
    now: Timestamp,
) -> Result<Option<Status>, StoreError> {
    let Some(mut s) = read(b, owner, id, now).await? else { return Ok(None) };
    if !s.downloadable() {
        return Ok(None);
    }
    b.delete(&[archive_key(owner, id)]).await?;
    s.archive = ArchiveState::Deleted;
    s.updated_at = now;
    put_status(b, &s).await?;
    Ok(Some(s))
}

/// A download ticket for an exported archive, good for `TICKET_MS`.
pub async fn ticket<B: Bucket>(b: &B, s: &Status, nonce: &str, now: Timestamp) -> Result<(), StoreError> {
    let exp = json!({ "exp": now.0 + TICKET_MS }).to_string();
    b.put(&ticket_key(s.owner, s.id, nonce), exp.as_bytes()).await
}

/// Whether a ticket admits a download now.
pub async fn redeem<B: Bucket>(
    b: &B,
    owner: AccountId,
    id: i64,
    nonce: &str,
    now: Timestamp,
) -> Result<bool, StoreError> {
    if !nonce_ok(nonce) {
        return Ok(false);
    }
    let Some(v) = b.get(&ticket_key(owner, id, nonce)).await? else { return Ok(false) };
    let exp = serde_json::from_slice::<Value>(&v).ok().and_then(|v| v["exp"].as_u64()).unwrap_or(0);
    Ok(now.0 <= exp)
}

// ---- the archive ----

/// The owner as its archive records name it.
#[derive(Clone, Debug, Default)]
pub struct ExportOwner {
    pub login: String,
    pub org: bool,
    /// An org's members by login.
    pub members: Vec<(String, OrgRole)>,
    pub teams: Vec<ExportTeam>,
}

#[derive(Clone, Debug)]
pub struct ExportTeam {
    pub name: String,
    pub slug: String,
    pub members: Vec<String>,
    /// Grants on exported repositories, by `owner/name`.
    pub grants: Vec<(String, RepoPermission)>,
}

/// A repository's git data: its refs and one pack that holds every object they reach.
pub type GitData = (Vec<(RefName, ObjectId)>, Vec<u8>);

/// One repository's export: its tiers, its collaborators by login, and its git data unless excluded.
pub struct ExportRepo<'a> {
    pub source: String,
    pub core: &'a dyn Read,
    pub meta: &'a dyn Read,
    pub collaborators: Vec<(String, RepoPermission)>,
    /// The refs and one pack that holds every object they reach.
    pub git: Option<GitData>,
    /// Each file `export_files` names, by its archive path, with the bytes the blob store answered for its `BlobRef`.
    pub files: Vec<(String, Vec<u8>)>,
}

/// The files an export of `source` carries under `o` (F254), by archive path (`crate::migration::files`): an
/// attachment unless `exclude_attachments` or `exclude_metadata`, a release asset unless `exclude_releases` or
/// `exclude_metadata`, an LFS object unless `exclude_git_data`, since it sits in the repository's git directory; none
/// with `org_metadata_only`.
pub fn export_files(source: &str, meta: &dyn Read, o: &Options) -> BTreeMap<String, BlobRef> {
    let mut f = crate::migration::files(source, meta);
    f.retain(|p, _| {
        if p.starts_with("attachments/") {
            !o.exclude_attachments && !o.exclude_metadata
        } else if p.starts_with("release_assets/") {
            !o.exclude_releases && !o.exclude_metadata
        } else {
            !o.exclude_git_data
        }
    });
    if o.org_metadata_only {
        f.clear();
    }
    f
}

fn role_name(r: OrgRole) -> &'static str {
    match r {
        OrgRole::Admin => "admin",
        OrgRole::Member => "direct_member",
        OrgRole::BillingManager => "billing_manager",
    }
}

fn access(p: RepoPermission) -> &'static str {
    match p {
        RepoPermission::Read => "pull",
        RepoPermission::Triage => "triage",
        RepoPermission::Write => "push",
        RepoPermission::Maintain => "maintain",
        RepoPermission::Admin => "admin",
    }
}

/// The archive's records: users, the org and its teams, then each repository's own, as `import ghes` reads them.
pub fn records(
    host: &str,
    owner: &ExportOwner,
    repos: &[ExportRepo<'_>],
    users: &[String],
    who: &dyn Accounts,
    o: &Options,
) -> Records {
    let u = |l: &str| format!("https://{host}/{l}");
    let mut out = Records::default();
    let mut logins: Vec<&String> = users.iter().collect();
    logins.sort();
    logins.dedup();
    out.0.insert("users".into(), logins.iter().map(|l| json!({ "type": "user", "url": u(l), "login": l })).collect());
    if owner.org {
        let members: Vec<Value> = owner
            .members
            .iter()
            .map(|(l, r)| json!({ "user": u(l), "role": role_name(*r), "state": "active" }))
            .collect();
        out.0.insert(
            "organizations".into(),
            vec![json!({ "type": "organization", "url": u(&owner.login), "login": &owner.login, "members": members })],
        );
        let teams: Vec<Value> = owner
            .teams
            .iter()
            .map(|t| {
                json!({ "type": "team", "url": format!("https://{host}/orgs/{}/teams/{}", owner.login, t.slug),
                    "organization": u(&owner.login), "name": &t.name,
                    "members": t.members.iter().map(|m| json!({ "user": u(m), "role": "member" })).collect::<Vec<_>>(),
                    "permissions": t.grants.iter()
                        .map(|(r, p)| json!({ "repository": format!("https://{host}/{r}"), "access": access(*p) }))
                        .collect::<Vec<_>>() })
            })
            .collect();
        if !teams.is_empty() {
            out.0.insert("teams".into(), teams);
        }
    }
    if o.org_metadata_only {
        return out;
    }
    for r in repos {
        let mut rec = crate::migration::export(host, &r.source, r.core, r.meta, who);
        if o.exclude_metadata {
            rec.0.retain(|k, _| k == "repositories");
        }
        if o.exclude_releases {
            rec.0.remove("releases");
        }
        // An attachment record without its file would not import again (`crate::migration::plan`).
        if o.exclude_attachments {
            rec.0.remove("attachments");
        }
        if let Some(repo) = rec.0.get_mut("repositories").and_then(|v| v.first_mut()) {
            repo["collaborators"] = r
                .collaborators
                .iter()
                .map(|(l, p)| json!({ "user": u(l), "permission": access(*p) }))
                .collect::<Vec<_>>()
                .into();
        }
        for (k, v) in rec.0 {
            out.0.entry(k).or_default().extend(v);
        }
    }
    out
}

/// The bytes of each file `want` names (`export_files`), read from the blob store at its `BlobRef`, whose SHA-256 and
/// size `BlobStore::read` checks on every copy, so a corrupt copy is skipped and never reaches the archive. A file no
/// bucket holds fails the export, as a missing pack would, and so do files over `EXPORT_PACK_MAX` in all, which the
/// edge holds in memory beside the pack (F293).
pub async fn read_files<B: Bucket>(
    store: &crate::blob::BlobStore<'_, B>,
    repo: graftyard_types::RepoId,
    source: &str,
    want: BTreeMap<String, BlobRef>,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    if want.values().map(|b| b.bytes).sum::<u64>() > EXPORT_PACK_MAX as u64 {
        return Err(format!("{source}'s files are over the export's {EXPORT_PACK_MAX} bytes (F293)"));
    }
    let mut out = Vec::with_capacity(want.len());
    for (path, blob) in want {
        match store.read(repo, &blob).await {
            Ok(Some(f)) => out.push((path, f.bytes)),
            Ok(None) => return Err(format!("{source}: no bucket holds {path}")),
            Err(e) => return Err(format!("{source}: {path}: {}", e.0)),
        }
    }
    Ok(out)
}

/// A tar of ustar entries, gzipped.
struct Tar(flate2::write::GzEncoder<Vec<u8>>);

impl Tar {
    fn entry(&mut self, path: &str, body: Option<&[u8]>) -> Result<(), String> {
        let mut h = [0u8; 512];
        let (prefix, name) = if path.len() <= 100 {
            ("", path)
        } else {
            let cut = path[..path.len().min(156)].rfind('/').filter(|i| path.len() - i - 1 <= 100);
            let i = cut.ok_or_else(|| format!("{path}: too long for a ustar name"))?;
            (&path[..i], &path[i + 1..])
        };
        h[..name.len()].copy_from_slice(name.as_bytes());
        let octal = |h: &mut [u8; 512], at: usize, len: usize, v: u64| {
            let s = format!("{v:0w$o}", w = len - 1);
            h[at..at + len - 1].copy_from_slice(s.as_bytes());
        };
        octal(&mut h, 100, 8, if body.is_some() { 0o644 } else { 0o755 });
        octal(&mut h, 108, 8, 0);
        octal(&mut h, 116, 8, 0);
        octal(&mut h, 124, 12, body.map_or(0, |b| b.len() as u64));
        octal(&mut h, 136, 12, 0);
        h[156] = if body.is_some() { b'0' } else { b'5' };
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let w = |e: std::io::Error| e.to_string();
        self.0.write_all(&h).map_err(w)?;
        if let Some(b) = body {
            self.0.write_all(b).map_err(w)?;
            self.0.write_all(&vec![0u8; (512 - b.len() % 512) % 512]).map_err(w)?;
        }
        Ok(())
    }
}

/// The archive as `ghe-migrator` writes one: `schema.json`, the records, and each repository's bare git directory.
pub fn archive(
    host: &str,
    owner: &ExportOwner,
    repos: &[ExportRepo<'_>],
    users: &[String],
    who: &dyn Accounts,
    o: &Options,
) -> Result<Vec<u8>, String> {
    let mut t = Tar(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default()));
    t.entry("schema.json", Some(json!({ "version": SCHEMA_VERSION }).to_string().as_bytes()))?;
    let recs = records(host, owner, repos, users, who, o);
    for (kind, v) in &recs.0 {
        t.entry(&format!("{kind}_000001.json"), Some(Value::Array(v.clone()).to_string().as_bytes()))?;
    }
    if !o.org_metadata_only && !o.exclude_git_data {
        for r in repos {
            let Some((refs, pack)) = &r.git else { continue };
            let dir = format!("repositories/{}.git", r.source);
            let settings: Option<RepoSettings> = get_rec(r.core, "settings", &[]);
            let head = settings.map_or_else(|| "refs/heads/main".to_owned(), |s| s.default_branch.display());
            for d in ["", "/refs", "/refs/heads", "/refs/tags", "/objects", "/objects/info", "/objects/pack"] {
                t.entry(&format!("{dir}{d}/"), None)?;
            }
            t.entry(&format!("{dir}/HEAD"), Some(format!("ref: {head}\n").as_bytes()))?;
            t.entry(
                &format!("{dir}/config"),
                Some(b"[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = true\n"),
            )?;
            let mut sorted: BTreeMap<String, ObjectId> = BTreeMap::new();
            for (n, oid) in refs {
                sorted.insert(n.display(), *oid);
            }
            let packed: String = sorted.iter().map(|(n, oid)| format!("{} {n}\n", oid.hex())).collect();
            t.entry(&format!("{dir}/packed-refs"), Some(format!("# pack-refs with: sorted \n{packed}").as_bytes()))?;
            if !pack.is_empty() {
                let idx = crate::pack_idx::index(pack)?;
                let name = crate::pack_idx::pack_name(pack);
                t.entry(&format!("{dir}/objects/pack/{name}.pack"), Some(pack))?;
                t.entry(&format!("{dir}/objects/pack/{name}.idx"), Some(&idx))?;
            }
        }
    }
    if !o.org_metadata_only {
        for r in repos {
            for (path, bytes) in &r.files {
                t.entry(path, Some(bytes))?;
            }
        }
    }
    // The tar's end: two zero blocks, in the one gzip member.
    t.0.write_all(&[0u8; 1024]).map_err(|e| e.to_string())?;
    t.0.finish().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use futures_executor::block_on;
    use graftyard_types::DbId;

    use super::*;
    use crate::mem::MemBucket;

    const ORG: AccountId = AccountId(DbId(40));
    const T0: u64 = 1_800_000_000_000;

    fn status(id: i64) -> Status {
        let o = Options { repositories: vec!["octo/tool".into()], ..Options::default() };
        Status::new(id, guid([7; 16]), ORG, true, o, vec![json!({ "id": 7 })], Timestamp(T0))
    }

    fn state(b: &MemBucket, id: i64, at: u64) -> (State, ArchiveState) {
        let s = block_on(read(b, ORG, id, Timestamp(at))).unwrap().unwrap();
        (s.state, s.archive)
    }

    #[test]
    fn a_run_writes_pending_exporting_then_exported_with_the_archive() {
        let b = MemBucket::default();
        block_on(create(&b, &status(1))).unwrap();
        assert_eq!(state(&b, 1, T0), (State::Pending, ArchiveState::None));
        assert!(block_on(begin(&b, ORG, 1, Timestamp(T0 + 10))).unwrap().is_some());
        assert_eq!(state(&b, 1, T0 + 10), (State::Exporting, ArchiveState::None));
        assert!(block_on(begin(&b, ORG, 1, Timestamp(T0 + 11))).unwrap().is_none(), "a second run does not start");
        let s = block_on(finish(&b, ORG, 1, Ok(b"tar".to_vec()), || Timestamp(T0 + 20))).unwrap().unwrap();
        assert_eq!((s.state, s.archive), (State::Exported, ArchiveState::Held { bytes: 3 }));
        assert_eq!(block_on(b.get(&archive_key(ORG, 1))).unwrap().as_deref(), Some(&b"tar"[..]));
        // Long after, still exported: only a pending or exporting status dies.
        assert_eq!(state(&b, 1, T0 + 10 * DEAD_MS).0, State::Exported);
        // After seven days the archive is deleted, as GHES deletes it, and the status says so.
        assert_eq!(state(&b, 1, T0 + ARCHIVE_MS), (State::Exported, ArchiveState::Held { bytes: 3 }));
        assert_eq!(state(&b, 1, T0 + ARCHIVE_MS + 1), (State::Exported, ArchiveState::Deleted));
        assert!(block_on(b.get(&archive_key(ORG, 1))).unwrap().is_none());
        // Every object is under the org's prefix.
        assert!(b.keys().iter().all(|k| k.starts_with("migration/40/1/")), "{:?}", b.keys());
    }

    /// A run that dies at any point leaves `failed`, read by read, and a run that wakes late never writes `exported`.
    #[test]
    fn a_crash_at_any_step_leaves_failed() {
        // Dead before it began: still pending at DEAD_MS, failed after.
        let b = MemBucket::default();
        block_on(create(&b, &status(1))).unwrap();
        assert_eq!(state(&b, 1, T0 + DEAD_MS).0, State::Pending);
        assert_eq!(state(&b, 1, T0 + DEAD_MS + 1).0, State::Failed);
        let s = block_on(get_status(&b, ORG, 1)).unwrap().unwrap();
        assert_eq!(s.state, State::Failed, "the read wrote failed");
        assert!(s.error.unwrap().contains("stopped"));
        // Dead after it put the archive, before `exported`: failed, and the archive deleted.
        let b = MemBucket::default();
        block_on(create(&b, &status(2))).unwrap();
        block_on(begin(&b, ORG, 2, Timestamp(T0 + 1))).unwrap();
        block_on(b.put(&archive_key(ORG, 2), b"half")).unwrap();
        assert_eq!(state(&b, 2, T0 + DEAD_MS + 1), (State::Failed, ArchiveState::None));
        assert!(block_on(b.get(&archive_key(ORG, 2))).unwrap().is_none());
        // The same run waking now finds failed and leaves it.
        let s = block_on(finish(&b, ORG, 2, Ok(b"late".to_vec()), || Timestamp(T0 + DEAD_MS + 2))).unwrap().unwrap();
        assert_eq!(s.state, State::Failed);
        assert!(block_on(b.get(&archive_key(ORG, 2))).unwrap().is_none());
        // A run past its window, with no read in between, fails itself.
        let b = MemBucket::default();
        block_on(create(&b, &status(3))).unwrap();
        block_on(begin(&b, ORG, 3, Timestamp(T0 + 1))).unwrap();
        let s = block_on(finish(&b, ORG, 3, Ok(b"x".to_vec()), || Timestamp(T0 + RUN_MS + 1))).unwrap().unwrap();
        assert_eq!((s.state, s.archive), (State::Failed, ArchiveState::None));
        // A build error and a failed archive put both fail.
        let b = MemBucket::default();
        block_on(create(&b, &status(4))).unwrap();
        block_on(begin(&b, ORG, 4, Timestamp(T0 + 1))).unwrap();
        let s = block_on(finish(&b, ORG, 4, Err("a pack over 32 MiB".into()), || Timestamp(T0 + 2))).unwrap().unwrap();
        assert_eq!((s.state, s.error.as_deref()), (State::Failed, Some("a pack over 32 MiB")));
        block_on(create(&b, &status(5))).unwrap();
        block_on(begin(&b, ORG, 5, Timestamp(T0 + 1))).unwrap();
        b.fail_puts_under(Some(&archive_key(ORG, 5)));
        let s = block_on(finish(&b, ORG, 5, Ok(b"x".to_vec()), || Timestamp(T0 + 2))).unwrap().unwrap();
        assert_eq!(s.state, State::Failed);
        assert!(s.error.unwrap().contains("put failed"));
    }

    #[test]
    fn deleting_the_archive_removes_the_object_and_the_status_shows_it() {
        let b = MemBucket::default();
        block_on(create(&b, &status(1))).unwrap();
        assert!(block_on(delete_archive(&b, ORG, 1, Timestamp(T0))).unwrap().is_none(), "nothing to delete yet");
        block_on(begin(&b, ORG, 1, Timestamp(T0 + 1))).unwrap();
        block_on(finish(&b, ORG, 1, Ok(b"tar".to_vec()), || Timestamp(T0 + 2))).unwrap();
        let s = block_on(delete_archive(&b, ORG, 1, Timestamp(T0 + 3))).unwrap().unwrap();
        assert!(!s.downloadable());
        assert_eq!(state(&b, 1, T0 + 4), (State::Exported, ArchiveState::Deleted));
        assert!(block_on(b.get(&archive_key(ORG, 1))).unwrap().is_none());
        assert!(block_on(delete_archive(&b, ORG, 1, Timestamp(T0 + 5))).unwrap().is_none(), "deleted already");
    }

    #[test]
    fn a_list_is_newest_first_and_only_the_owner_s() {
        let b = MemBucket::default();
        for id in [3, 11, 7] {
            block_on(create(&b, &status(id))).unwrap();
        }
        let other = Status { owner: AccountId(DbId(41)), ..status(99) };
        block_on(create(&b, &other)).unwrap();
        block_on(b.put(&ticket_key(ORG, 3, &"a".repeat(32)), b"{}")).unwrap();
        let ids: Vec<i64> = block_on(list(&b, ORG, Timestamp(T0))).unwrap().iter().map(|s| s.id).collect();
        assert_eq!(ids, [11, 7, 3]);
        assert!(block_on(read(&b, ORG, 99, Timestamp(T0))).unwrap().is_none(), "another owner's export");
    }

    #[test]
    fn a_ticket_admits_a_download_for_a_minute() {
        let b = MemBucket::default();
        let s = status(1);
        let n = "0123456789abcdef0123456789abcdef";
        block_on(ticket(&b, &s, n, Timestamp(T0))).unwrap();
        assert!(block_on(redeem(&b, ORG, 1, n, Timestamp(T0 + TICKET_MS))).unwrap());
        assert!(!block_on(redeem(&b, ORG, 1, n, Timestamp(T0 + TICKET_MS + 1))).unwrap());
        assert!(!block_on(redeem(&b, ORG, 2, n, Timestamp(T0))).unwrap(), "another export's");
        assert!(!block_on(redeem(&b, ORG, 1, "../status", Timestamp(T0))).unwrap());
    }

    /// F254: the export takes each file's bytes only from a copy whose SHA-256 and size are its `BlobRef`'s: a corrupt
    /// copy in the first bucket is skipped for a good one, and a file whose every copy is corrupt or gone fails the
    /// export rather than writing wrong bytes.
    #[test]
    fn an_export_takes_only_a_file_s_checked_bytes() {
        use crate::blob::BlobStore;
        use crate::key::R2Key;
        use graftyard_types::{ChainId, Region, RepoId, RequestId, Site, SiteId, SiteLink, SiteTable, Ulid};
        let site = |id: u8, region| Site {
            id: SiteId(id),
            script: format!("s{id}"),
            account: "x".into(),
            region,
            jurisdiction: None,
            bucket: format!("b{id}"),
            release: None,
            link: SiteLink::Binding { member_class: "Member".into() },
            spare: false,
        };
        let sites = SiteTable(vec![site(0, Region::Enam), site(1, Region::Weur), site(2, Region::Apac)]);
        let (a, b, c) = (MemBucket::default(), MemBucket::default(), MemBucket::default());
        let bk = [(SiteId(0), &a), (SiteId(1), &b), (SiteId(2), &c)];
        let store = BlobStore { sites: &sites, buckets: &bk, copies: crate::Copies::TwoRegions };
        let repo = RepoId(DbId(7));
        let meta = crate::ObjectMeta { chain: ChainId::Repo(repo), request: RequestId(Ulid(5)) };
        let blob = block_on(store.place(repo, b"asset bytes", None, meta)).unwrap().blob();
        let key = R2Key::Blob { repo, oid: blob.oid }.to_string();
        let path = "release_assets/x/tool.tgz".to_owned();
        let want = || BTreeMap::from([(path.clone(), blob)]);
        let first = blob.sites.iter().next().unwrap();
        let bucket = |s: SiteId| bk.iter().find(|(id, _)| *id == s).unwrap().1;
        bucket(first).plant(&key, b"asset bytez", Timestamp(0), &[]);
        let got = block_on(read_files(&store, repo, "o/r", want())).unwrap();
        assert_eq!(got, vec![(path.clone(), b"asset bytes".to_vec())], "the corrupt first copy is skipped");
        for (_, k) in &bk {
            k.plant(&key, b"asset bytez", Timestamp(0), &[]);
        }
        let e = block_on(read_files(&store, repo, "o/r", want())).unwrap_err();
        assert!(e.contains("no bucket holds release_assets/x/tool.tgz"), "{e}");
        let big = BTreeMap::from([(path.clone(), crate::blob::BlobRef { bytes: EXPORT_PACK_MAX as u64 + 1, ..blob })]);
        assert!(block_on(read_files(&store, repo, "o/r", big)).unwrap_err().contains("F293"));
    }

    #[test]
    fn the_start_body_is_ghes_s_and_lock_repositories_is_lacked() {
        let ok = options(&json!({ "repositories": ["octo/tool"], "exclude_releases": true })).unwrap();
        assert!(ok.exclude_releases && !ok.exclude_git_data);
        assert_eq!(
            options(&json!({ "repositories": ["a/b"], "lock_repositories": true })),
            Err(Refused::Lacks("lock_repositories"))
        );
        assert!(options(&json!({ "repositories": ["a/b"], "lock_repositories": false })).is_ok());
        for bad in [
            json!({}),
            json!({ "repositories": [] }),
            json!({ "repositories": ["a/b"], "org_metadata_only": true }),
            json!({ "repositories": ["a/b"], "exclude": ["issues"] }),
            json!({ "repositories": [1] }),
            json!({ "repositories": ["a/b"], "exclude_metadata": "yes" }),
        ] {
            assert!(matches!(options(&bad), Err(Refused::Invalid(_))), "{bad}");
        }
        assert!(options(&json!({ "repositories": [], "org_metadata_only": true })).is_ok());
        assert_eq!(guid([0; 16]), "00000000-0000-4000-8000-000000000000");
        assert!(new_id(Timestamp(T0), 999) < 1 << 53);
    }
}
