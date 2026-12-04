//! The lifeboat's pure half (`design/DESIGN.md`, "Install operations", Lifeboat; Shape, "Lifeboat feed";
//! `decisions/DECISIONS.md`, "`lifeboat-learner`").
//!
//! The lifeboat keeps a read-only copy of an install off Cloudflare: each chain is a learner of the site script's own
//! member classes, fed committed rows by an importer (`graftyard_raft::import`) and never by a leader. This crate
//! decides what the bundle does and holds no I/O:
//!
//! - `puller`: where the next rows come from. The R2 feed while it is fresh; once its newest object is older than
//!   `FEED_STALE_MS`, each known chain's tail from the edge's export endpoints, signed with the lifeboat key
//!   (`graftyard_identity::lifeboat`), which serve from followers and learners and never the leader; back to the feed
//!   once it moves again. Every chain's rows stay contiguous whichever source gave them, and a halted chain stays
//!   halted.
//! - `status`: `LifeboatStatus` and the `X-Graftyard-Lifeboat-Lag` header every response carries.
//! - `blob`: `graft-blob`'s durable create-only write and its checked reads and scrub, over the `Fs` trait.
//! - `r2`: `graft-blob`'s R2 store for an evaluation install on workerd, over the same `Fs` calls.
//! - `acme`: when to renew the certificate through DNS-01, and the challenge record's name.
//! - `git`: the git copy, `graft-git` fed by the shards' own catch-up from each repository's learner.

pub mod acme;
pub mod blob;
pub mod feed;
pub mod git;
pub mod pass;
pub mod puller;
pub mod r2;
pub mod status;

/// The puller's one Durable Object in the bundle, which the front asks for the copy's status.
pub const PULLER_OBJECT: &str = "puller";
