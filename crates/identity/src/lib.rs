//! Identity: the `Ids` group and `DbId` blocks, the `Names` shards, the `Tokens` shards, and an owner's `Authz` chain.
//!
//! Milestone 1 built the minimal identity (`build/BUILD-PLAN.md`, M1-WP7; `decisions/DECISIONS.md`, "Milestone 1 builds
//! minimal identity"): login claims, `Account` rows, owner placement records and `RepoOwner`, an owner's `Authz`
//! record with admin grants and `RepoName` entries, and stored-token authentication. Milestone 3 adds App and OAuth app
//! records and their names (M3-WP1, `apps`), every token kind's routing and the short-lived codes (M3-WP2), each
//! account's login on its `account_shard` (F50), the `Audit` finisher's plans (`finish`), and the follow-ups the edge
//! sends after each commit point (`edge`). Every group is a
//! `graftyard_raft::Command` with its fold. Pure Rust: no Workers dependency, no clock and no randomness but what the
//! caller passes in.

mod access;
mod agents;
pub mod appauth;
mod apps;
pub mod audit;
mod authz;
mod cache;
mod compat;
mod credential;
pub mod edge;
pub mod email;
mod enc;
pub mod export_token;
pub mod factors;
pub mod finish;
pub mod glob;
pub mod gpg;
pub mod group_move;
mod identity;
mod ids;
pub mod legacy;
pub mod lifeboat;
pub mod manifest;
mod names;
pub mod oidc;
mod org;
mod overlay;
pub mod password;
mod placement;
pub mod sealed;
pub mod stateless;
pub mod tenant;
mod tokens;
pub mod webauthn;

pub use access::{
    Decision, ReadAction, RepoAccess, Visibility, WriteAction, app_permission, authorize, authorize_app,
    authorize_read, authorize_write, permission, site_admin, token_allows,
};
pub use agents::{AgentApp, AgentKind, SessionId, WorkspaceMode, install_account};
pub use apps::{
    Access, AppId, AppKey, AppRecord, CLIENT_SECRETS_MAX, ClientId, EventKind, InstallationId, OAuthAppRecord,
    PermissionSet, RsaPublic, SecretHash, Slug, Url, redirect_allowed,
};
pub use authz::{
    AccountKind, AccountTombstone, ActionsRows, ActionsSubstitution, AgentRows, AuthzCmd, AuthzErr, AuthzEvent,
    AuthzFold, AuthzMore, AuthzOp, AuthzOut, AuthzRead, AuthzScratch, CREATE_INIT_MAX, CodeModeRows, CursorRows,
    InstallationRow, InstallationState, NameEpoch, OrgRole, OrgRows, RETAIN_DELETED_MS, RepoEntry, RepoPermission,
    SITE_ADMIN_REASON_MAX, SubstitutionRows, TombstoneRows, TwoFactorRows, actions_row, sole_admin_of_requiring,
};
pub use cache::{IDENTITY_BUDGET_PER_ISOLATE, IdentityCache, Lookup, READ_CACHE, RequestClass};
pub use credential::{
    Actor, BaseRows, Credential, CredentialRefusal, IdentityDep, NetworkRows, OrgId, Own, Principal, UserId,
    WebSessionId, check_credential, credential_chains,
};
pub use identity::{
    ADMIN_AUDIT_MAX, AUDIT_KEEP, AccountCapture, AuditEvent, CredentialEvent, CredentialRef, GrantRow, IDENTITY_FORMAT,
    IDENTITY_FORMAT_V2, IDENTITY_FORMAT_V3, IDENTITY_FORMAT_V4, IDENTITY_FORMAT_V5, IDENTITY_FORMAT_V6,
    IDENTITY_FORMAT_V7, IDENTITY_FORMAT_V8, IDENTITY_FORMAT_V9, IdentityCmd, IdentityErr, IdentityEvent, IdentityFold,
    IdentityMore, IdentityOp, IdentityOut, IdentityScratch, McpGrant, McpRows, RecordAt, SessionEvent, SsoEvent,
    ThreadId, ThreadRow, UserRecord, UserRows, WatchRow, admin_audit_line, key_fingerprint,
};
pub use ids::{IdBlock, IdCursor, IdsCmd, IdsErr, IdsEvent, IdsFold, IdsScratch};
pub use manifest::{ManifestCode, ManifestRows};
pub use names::{
    AccountRow, ClientRoute, CursorPart, ForkRows, Login, LoginKey, LoginRow, NAME_SHARDS, NameError, NameKey,
    NamesCmd, NamesErr, NamesEvent, NamesFold, NamesMore, NamesOp, NamesOut, NamesRead, NamesScratch, RESERVED,
    RepoName, RepoNameKey, Shortcode, SlugRow, account_shard, name_shard,
};
pub use org::{
    INVITATION_TTL, InstanceAuth, InvitationEvent, InvitationGrant, InvitationId, InvitationRow, Invitee, LdapConfig,
    OidcConfig, OrgPolicy, SamlConfig, SignInMethod, TeamEvent, TeamId, TeamRow, is_install_account,
};
pub use placement::validate_record;
pub use tokens::{
    AUTHORIZATION_CODE_TTL, CodeKind, CodeRow, DEVICE_CODE_TTL, Ed25519Public, Family, Fingerprint, GrantId, Jti, Kid,
    OpaqueToken, RedrawExhausted, RepoScope, SHARDS_PER_FAMILY, SIGN_IN_LINK_TTL, ScopeSet, SshKeyRow, TOKEN_SHARDS,
    TokenError, TokenFields, TokenKind, TokenRow, TokensCmd, TokensErr, TokensEvent, TokensFold, TokensMore, TokensOp,
    TokensRead, TokensScratch, VerifyingKeyRow, WriteScope, code_hash, draw_device_code, draw_secret, draw_secret_on,
    family_of, fingerprint_shard, jti_shard, lifeboat_shard, scope_allows, shard_of_hash, token_shard,
};

use graftyard_raft::Format;

/// Stored formats of the identity groups' commands and events. `crates/raft` uses family 0 and the test and
/// register folds family 1; no registry of family numbers exists yet, so these are this crate's choice.
pub const NAMES_FORMAT: Format = Format { family: 0x10, version: 1 };
pub const TOKENS_FORMAT: Format = Format { family: 0x11, version: 1 };
pub const AUTHZ_FORMAT: Format = Format { family: 0x12, version: 1 };
pub const IDS_FORMAT: Format = Format { family: 0x13, version: 1 };
/// Milestone 3's formats: every command that writes an event Milestone 1 did not have. A member reads them once its
/// release lists them, and the edge sends them only once `FormatsEnable` enabled them (`design/SHARED.md`, "Record
/// formats and the two-release rule"). Milestone 1's commands keep version 1, so their entries are unchanged.
pub const NAMES_FORMAT_V2: Format = Format { family: 0x10, version: 2 };
pub const TOKENS_FORMAT_V2: Format = Format { family: 0x11, version: 2 };
pub const AUTHZ_FORMAT_V2: Format = Format { family: 0x12, version: 2 };
/// AM1-WP2's `AgentApp` rows and the org's agent settings. Sent only once `FormatsEnable` enabled it.
pub const AUTHZ_FORMAT_V3: Format = Format { family: 0x12, version: 3 };
/// The `Audit` consumer's cursor on `Authz` chains (`crate::audit`), which finishes transfers and enterprise changes.
/// Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V4: Format = Format { family: 0x12, version: 4 };
/// F59: `AuthzOp::CreateRepoWith`, whose entry also records `AuthzEvent::RepoCreate` so the `Audit` consumer can
/// finish or abort the create, and `AuthzOp::AbortCreate`, the abort's release of the name. Read and enabled on the
/// same terms as version 2. Versions 5 to 10 are other work's.
pub const AUTHZ_FORMAT_V11: Format = Format { family: 0x12, version: 11 };
/// M4-WP3: the owner's `SealKey`s and its org Actions secrets and variables (`AuthzOp::PutSealKey` to
/// `DeleteOrgVariable`, `AuthzEvent::SealKey`, `OrgSecret`, `OrgVariable`). Read and enabled on the same terms as
/// version 2.
pub const AUTHZ_FORMAT_V12: Format = Format { family: 0x12, version: 12 };
/// `app-hook-config`: `AuthzOp::SetAppHook`, `PATCH /app/hook/config`'s patch of an App's webhook and secret. It writes
/// only `AuthzEvent::App`, which members read since version 2, so the format guards the op alone. Read and enabled on
/// the same terms as version 2.
pub const AUTHZ_FORMAT_V13: Format = Format { family: 0x12, version: 13 };
/// `gh-token`: `AuthzOp::Install` of the Actions App on an owner (`crate::authz::actions_row`), which `acquirejob`
/// commits before it mints the owner's first job token. It writes only `AuthzEvent::Installation`, which members read
/// since version 2; the format guards `decide`'s rule for it, which needs no `Names` route and no App record. Read and
/// enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V14: Format = Format { family: 0x12, version: 14 };
/// BF-76 (`pin-map`): `AuthzOp::SetActionsSubstitution` and `AuthzEvent::ActionsSubstitution`, an org's tag
/// substitution and approved pin-map digest. Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V15: Format = Format { family: 0x12, version: 15 };
/// AM3-WP2a: `AuthzOp::CreateFork` and `AuthzEvent::ForkCreate`, a fork's create with its parent and network
/// (`build/BUILD-PLAN.md`, AM3-WP2a). Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V16: Format = Format { family: 0x12, version: 16 };
/// AM4-WP3: `AuthzOp::SetCodeMode` and `AuthzEvent::CodeMode`, an org's `OrgPolicy.code_mode` (`decisions/DECISIONS.md`,
/// "`codemode-own-lane`"). Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V17: Format = Format { family: 0x12, version: 17 };
/// M7-WP13: a site admin's account delete and undelete and repository undelete (`AuthzOp::DeleteAccount`,
/// `UndeleteAccount`, `UndeleteRepo`; `AuthzEvent::Deleted` and `Undeleted`, canonical tags 11 and 12, which M3 kept
/// for them). Read and enabled on the same terms as version 2. No entry before it holds an account tombstone, so the
/// refusals it adds bind only entries after its first `Deleted` (`decisions/DECISIONS.md`, "`site-admin`").
pub const AUTHZ_FORMAT_V18: Format = Format { family: 0x12, version: 18 };
/// M7-WP10: `AuthzOp::SetTwoFactorRequired` and `AuthzEvent::TwoFactorRequired`, an org's
/// `OrgPolicy.two_factor_required`. Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V19: Format = Format { family: 0x12, version: 19 };
/// M7-WP6: `AuthzOp::Legacy` and `AuthzEvent::Legacy`, an import's `legacy_id` rows for accounts, teams, and
/// repositories on the importing owner's chain (`crate::legacy`). Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V20: Format = Format { family: 0x12, version: 20 };
/// AM3-WP6: the GitHub App manifest flow (`crate::manifest`), `AuthzOp::PutManifestApp` and `ConvertManifest` and the
/// one-hour code's row, `AuthzEvent::ManifestCode`. Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V21: Format = Format { family: 0x12, version: 21 };
/// M7-WP14 residency (`decisions/DECISIONS.md`, "`residency`"): `AuthzOp::ReserveTransferResident`, a transfer's
/// commit point refused `AuthzErr::Residency` across a residency boundary, and `AuthzOp::CreateDetachedFork`, a fork
/// whose network is its own id. Read and enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V22: Format = Format { family: 0x12, version: 22 };
/// M7-WP3 (`decisions/DECISIONS.md`, "`tenant-app-keys`"): `AuthzOp::SetTenantAppKey` and `AuthzEvent::TenantAppKey`,
/// the key an owner's installations of a `GraftyardRun` App take JWTs of in managed mode (`crate::tenant`). Read and
/// enabled on the same terms as version 2.
pub const AUTHZ_FORMAT_V23: Format = Format { family: 0x12, version: 23 };
/// The `Audit` consumer's cursor on `Names` and `Tokens` shards (`crate::audit`), M3's close. Read and enabled on the
/// same terms as version 2.
pub const NAMES_FORMAT_V3: Format = Format { family: 0x10, version: 3 };
/// AM3-WP2a: `NamesOp::RepoOwnerIn` and `NamesEvent::ForkOwner`, a fork's `RepoOwner` row with its network
/// (`build/BUILD-PLAN.md`, AM3-WP2a). Read and enabled on the same terms as version 2.
pub const NAMES_FORMAT_V4: Format = Format { family: 0x10, version: 4 };
pub const TOKENS_FORMAT_V3: Format = Format { family: 0x11, version: 3 };
/// AM2-WP1: `StoreWith` of a `ghu_` from `token/scoped`, which may carry `repos` and an MCP grant's `grant` and
/// `write` (`TokenFields::fits_at`). Read and enabled on the same terms as version 2.
pub const TOKENS_FORMAT_V4: Format = Format { family: 0x11, version: 4 };
/// M6-WP3's `lifeboat-revoke`: `StoreLifeboat`, whose entry revokes every earlier lifeboat token of the account with
/// `TokensEvent::LifeboatRevoked`. Read and enabled on the same terms as version 2; the lifeboat token route answers
/// 503 until it is enabled.
pub const TOKENS_FORMAT_V5: Format = Format { family: 0x11, version: 5 };
/// M7-WP16: a token or code whose classic scopes are stored as it was asked (`ScopeSet::NAMED`). The bytes are
/// version 1's and 2's; the format only keeps a named set off the log until the edge enables it, after which a token
/// acts within its scopes (`decisions/DECISIONS.md`, "`classic-scopes`"). Read and enabled on the same terms as
/// version 2.
pub const TOKENS_FORMAT_V6: Format = Format { family: 0x11, version: 6 };
