//! The repository chain's half of the audit stream (`design/AGENT-LAYER.md`, "GHES compatibility", Audit fields;
//! `research/agents.md` 4.1, 4.13, R6; `build/BUILD-PLAN.md`, AM3-WP6): who a push was, as GHES 3.22's audit log names
//! it, and the rows the repository `Audit` consumer streams to `AUDIT_STREAM` from its cursor (`workers/site`,
//! `repo_audit`). There is no audit-log REST API: the stream is the audit log.
//!
//! - **The event.** A push the edge marked (format 32.54, `crate::repo::REPO_FORMAT_AUDIT`) that applies at least one
//!   ref writes `RepoEvent::Audit(AuditActor)` right after its `Refs`, decided from the command and the `deps` folds
//!   alone (`actor`). An unmarked push never writes it, and the fold writes no row for it.
//! - **The rows.** `stream_rows` gives one row per audited event of a committed entry, keyed `{chain}:{index}:{slot}`
//!   as `graftyard_identity::audit::stream_rows` keys an identity chain's: `git.push` for a `Refs` (with GHES's four
//!   agent fields when an `Audit` for the same push follows it) and `pull_request.create` for a `PrOpened`. Every
//!   other event is skipped for now. A row names ids, ref names, and GHES's texts, never a hash, key, or secret.

use graftyard_identity::audit::StreamRow;
use graftyard_identity::{Actor, AppId, AuthzRead, Credential, TokenKind};
use graftyard_raft::admit::AdmitClass;
use graftyard_raft::{EntryBody, LogEntry};
use graftyard_types::{ChainId, RequestId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};

use crate::agent::SessionId;
use crate::repo::{AuditMark, Push, RepoEvent};

/// GHES 3.22's `programmatic_access_type` values that a push's credential can have
/// (`research/agents.md` 4.1 and 4.13). A web session or an SSH key has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessType {
    UserToServer,
    ServerToServer,
    PersonalAccessTokenClassic,
    FineGrained,
    OAuth,
}

impl AccessType {
    /// The value GHES's audit log writes.
    pub fn ghes(self) -> &'static str {
        match self {
            AccessType::UserToServer => "GitHub App user-to-server token",
            AccessType::ServerToServer => "GitHub App server-to-server token",
            AccessType::PersonalAccessTokenClassic => "Personal access token (classic)",
            AccessType::FineGrained => "Fine-grained personal access token",
            AccessType::OAuth => "OAuth access token",
        }
    }

    /// A stored token's kind. A refresh token never authenticates a push.
    pub fn of_kind(k: TokenKind) -> Option<AccessType> {
        match k {
            TokenKind::Pat => Some(AccessType::PersonalAccessTokenClassic),
            TokenKind::FineGrained => Some(AccessType::FineGrained),
            TokenKind::OAuth => Some(AccessType::OAuth),
            TokenKind::UserToServer => Some(AccessType::UserToServer),
            TokenKind::Installation => Some(AccessType::ServerToServer),
            TokenKind::Refresh => None,
        }
    }
}

/// `RepoEvent::Audit`'s payload: GHES 3.22's agent fields for the push `push`. `app` is the acting App, or the App
/// of a user-to-server token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditActor {
    pub push: RequestId,
    pub actor_is_agent: bool,
    pub actor_is_bot: bool,
    pub app: Option<AppId>,
    pub agent_session_id: Option<SessionId>,
    pub access: Option<AccessType>,
}

/// The stored token a push's credential names, as `decide` read its `Tokens` row: its kind and its App.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenSeen {
    pub kind: TokenKind,
    pub app: Option<AppId>,
}

/// The `AuditActor` of a marked push, from the command and what its `decide` read: the install's `Authz` from the
/// deps (never the edge's), the stored token's row, and the session `decide` verified live (`AgentActor::task`).
/// `actor_is_agent` is `crate::agent::admit_class`'s Agent with the request's `X-Graftyard-Agent-Session` bit.
pub fn actor(
    p: &Push,
    mark: AuditMark,
    install: Option<&dyn AuthzRead>,
    token: Option<TokenSeen>,
    verified: Option<&SessionId>,
) -> AuditActor {
    let token_app = token.and_then(|t| t.app);
    let class = crate::agent::admit_class(&p.actor, install, token_app, &p.provenance, mark.session_header);
    let access = match &p.actor.credential {
        Credential::Stateless(_) => Some(AccessType::ServerToServer),
        Credential::Stored(_) => token.and_then(|t| AccessType::of_kind(t.kind)),
        Credential::Session(_) | Credential::Ssh(_) => None,
    };
    let app = match p.actor.actor {
        Actor::App { app, .. } => Some(app),
        Actor::User(_) | Actor::SiteAdmin(_) | Actor::Anonymous => token_app,
    };
    AuditActor {
        push: p.request,
        actor_is_agent: class == AdmitClass::Agent,
        actor_is_bot: matches!(p.actor.actor, Actor::App { .. }),
        app,
        agent_session_id: verified.cloned(),
        access,
    }
}

/// The audit stream rows of entry `e` of repository chain `chain`: a `git.push` per `Refs` and a
/// `pull_request.create` per `PrOpened`. Every other event is skipped for now, the `Audit` event included, whose
/// fields ride its push's row.
pub fn stream_rows(chain: ChainId, e: &LogEntry<RepoEvent>) -> Vec<StreamRow> {
    let EntryBody::Events(evs) = &e.body else { return Vec::new() };
    let ChainId::Repo(repo) = chain else { return Vec::new() };
    let mut out = Vec::new();
    for (slot, ev) in evs.iter().enumerate() {
        let mut fields = Map::new();
        fields.insert("repo".into(), json!(repo.0.0));
        let action = match ev {
            RepoEvent::Refs { push, actor, updates, .. } => {
                if let Some(a) = actor {
                    fields.insert("actor".into(), json!(a.0.0));
                }
                let refs: Vec<String> = updates.iter().map(|u| u.name.display()).collect();
                fields.insert("refs".into(), json!(refs));
                let audit = evs.iter().find_map(|x| match x {
                    RepoEvent::Audit(a) if a.push == *push => Some(a),
                    _ => None,
                });
                if let Some(a) = audit {
                    fields.insert("app".into(), json!(a.app.map(|x| x.0.0)));
                    fields.insert("actor_is_agent".into(), json!(a.actor_is_agent));
                    fields.insert("actor_is_bot".into(), json!(a.actor_is_bot));
                    fields.insert("agent_session_id".into(), json!(a.agent_session_id.as_ref().map(|s| s.text())));
                    fields.insert("programmatic_access_type".into(), json!(a.access.map(AccessType::ghes)));
                }
                "git.push"
            }
            RepoEvent::PrOpened { n, capture, .. } => {
                let author = capture.issue.author;
                let bot = author.and_then(AppId::of_bot);
                if let Some(a) = author.filter(|_| bot.is_none()) {
                    fields.insert("actor".into(), json!(a.0.0));
                }
                fields.insert("pull_request_id".into(), json!(capture.issue.id.0));
                let meta = evs.iter().find_map(|x| match x {
                    RepoEvent::AgentMeta { n: m, meta } if m == n => Some(meta),
                    _ => None,
                });
                fields.insert("app".into(), json!(meta.map(|m| m.app).or(bot).map(|x| x.0.0)));
                fields.insert("actor_is_agent".into(), json!(meta.is_some()));
                fields.insert("actor_is_bot".into(), json!(meta.is_some() || bot.is_some()));
                if let Some(m) = meta {
                    fields.insert("agent_session_id".into(), json!(m.session.as_ref().map(|s| s.text())));
                }
                "pull_request.create"
            }
            _ => continue,
        };
        out.push(StreamRow {
            id: format!("{chain}:{}:{slot}", e.index.0),
            chain: chain.to_string(),
            index: e.index.0,
            slot: slot as u16,
            at: e.at.0,
            action: action.into(),
            fields,
        });
    }
    out
}
