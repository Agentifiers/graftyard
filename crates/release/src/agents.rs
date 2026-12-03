//! The agents account's view of the install's `Release` group (`design/AGENT-LAYER.md`, Shape, "Controller",
//! `AgentsAnchor`, `AgentsReleaseView`, and `forward`; AM3-WP1), pure, so `graft-agents-front` and the agents
//! `graft-ops` run the same rules and LF-8 is tested here.
//!
//! - **The feed.** `GET /api/graftyard/v1/release/entries?after=` answers the install's committed entries in index
//!   order, as stored, each with its index and the time of the entry it committed in (`feed`). Index 1 is the genesis.
//! - **The view.** `AgentsReleaseView` replays them through the group's own `check` and `apply` against the
//!   `AgentsAnchor`: an entry is taken only at the next index, only when bound to the anchored install, and only under
//!   the `Keys` chain that starts at a genesis signed by the anchored customer key. So an entry for another install, a
//!   `Keys` not signed by the customer key of the latest accepted `Keys`, and an entry out of index order are refused,
//!   and a refused entry moves nothing (`extend`). An entry at an index the view holds must be the one it applied
//!   there, byte for byte: other bytes mean the install's signed history holds two entries at one index, which is
//!   refused as `Equivocation` and pages (LF-8 r1, OPEN-QUESTIONS A55).
//! - **Never backward, fail static.** A page that starts past the view is a gap, and a page whose entries the view
//!   already holds, byte for byte, adds nothing, so no answer moves the view to a lower index. A refresh that fails keeps the last view;
//!   `Freshness` (from `view`) says when to try again and that no request waits on it.
//! - **The pin.** `controller_override` is the override `graft-agents-front` sets on `graft-controller`: `Some` only
//!   while `Pointers.controller` is `Some`, so a `None` pointer follows the deployment split (the base's pin-only rule).
//!   While a `ControllerRoll`'s split is deployed, `controller_default` is N, and `controller_pin` pins it for an
//!   isolate whose view has not shown the roll: the split applies only once a verified view says so (LF-7 r1,
//!   OPEN-QUESTIONS A53). A view that is a prefix of the history (not `caught_up`) pins the default too, never its own
//!   pointer or the split (LM-3 r1, OPEN-QUESTIONS A56).
//!
//! The view replays every entry, not only the agents' kinds, because the `Keys`, `prev`, and intent rules are the
//! group's and depend on the whole history; the endpoint therefore serves every committed entry, and the agents
//! account learns no more than the entries' signed bytes, which carry no secret.

use graftyard_types::{Digest, Index, Timestamp};

use crate::group::Accepted;
use crate::types::{IntentId, KeyId, Keys, Script, SecretName, VersionId};
use crate::view::version_override;
use crate::{Anchor, InstallId, Refusal, ReleaseFold};

/// What `graftyard agents init` sets as script variables on `graft-agents-front` and the agents `graft-ops`: the
/// install's trust anchor, as the install's own scripts carry it, and the install's hostname, where the view is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentsAnchor {
    pub install: InstallId,
    pub customer: KeyId,
    pub host: Box<str>,
}

impl AgentsAnchor {
    fn anchor(&self) -> Anchor {
        Anchor { install: self.install, customer: self.customer }
    }
}

/// The part of the install's `Release` fold the agents account acts on: the fold it replayed, from which `index`,
/// `keys`, `controller`, and `current` are read, the digest of the entry it applied at each index, from 1, which an
/// answer at a held index is checked against (32 bytes an entry), and whether the last page it took was the edge's last
/// (`caught_up`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentsReleaseView {
    fold: ReleaseFold,
    applied: Vec<Digest>,
    caught_up: bool,
}

/// How many entries one `GET release/entries` page carries at most (`design/AGENT-LAYER.md`, "API reference": lists
/// take `per_page`, default 30, at most 100).
pub const ENTRIES_PER_PAGE: usize = 100;

impl AgentsReleaseView {
    /// The index of the last entry taken: the `after` of the next read.
    pub fn index(&self) -> Index {
        Index(self.fold.count)
    }

    /// The latest accepted `Keys`, once the genesis is taken.
    pub fn keys(&self) -> Option<&Keys> {
        self.fold.keys.as_ref()
    }

    /// `Pointers.controller`: `Some` only after a pre-signed `ControllerPointer` undo, until the next `ControllerRoll`.
    pub fn controller(&self) -> Option<VersionId> {
        self.fold.pointers.get(Script::Controller)
    }

    /// The intent the group is running, if any.
    pub fn current(&self) -> Option<IntentId> {
        self.fold.current.as_deref().map(|c| c.intent.id)
    }

    /// The fold the view replayed, for the agents `graft-ops`, which runs `ops::next` on it.
    pub fn fold(&self) -> &ReleaseFold {
        &self.fold
    }

    /// Whether the view has taken the edge's last page, one shorter than `ENTRIES_PER_PAGE`, since it last took an
    /// entry, so it is the group's state as of that read and not a prefix of its history. A full page that took
    /// entries, or a page refused after it took some, leaves it a prefix until a short page is taken; a page that took
    /// nothing and is not short changes nothing. A prefix can hold a pin or a roll the rest of the history already
    /// ended (LM-3 r1, OPEN-QUESTIONS A56).
    pub fn caught_up(&self) -> bool {
        self.caught_up
    }

    /// Takes a page of `(index, stored bytes, entry time)` that the edge answered, in order. A page that starts at or
    /// before the view's index comes from a member behind it: an entry the view holds is skipped when its bytes are
    /// the ones applied at that index, never replayed over it, so no answer moves the view to a lower index; other
    /// bytes there are `Equivocation`, two signed histories, and stop the page. Every other entry must be the next
    /// index, bound to the anchored install, and pass the group's `check` on the view's fold, whose `Keys` chain began
    /// at a genesis signed by the anchored customer key. The first entry that fails stops the page with its refusal,
    /// and the view keeps what it held, with the entries before it. Returns how many entries it took.
    pub fn extend(&mut self, anchor: &AgentsAnchor, page: &[(Index, Vec<u8>, Timestamp)]) -> Result<u64, Refusal> {
        let held = self.fold.count;
        let took = self.take(anchor, page);
        if took.is_ok() && page.len() < ENTRIES_PER_PAGE {
            self.caught_up = true;
        } else if self.fold.count > held {
            self.caught_up = false;
        }
        took
    }

    fn take(&mut self, anchor: &AgentsAnchor, page: &[(Index, Vec<u8>, Timestamp)]) -> Result<u64, Refusal> {
        let a = anchor.anchor();
        let held = self.fold.count;
        let mut n = 0;
        for (index, bytes, at) in page {
            if index.0 <= held {
                let i = usize::try_from(index.0).ok().and_then(|i| i.checked_sub(1));
                if i.and_then(|i| self.applied.get(i)) == Some(&Accepted::digest_of(bytes)) {
                    continue;
                }
                return Err(Refusal::Equivocation { index: index.0 });
            }
            if index.0 != self.fold.count + 1 {
                return Err(Refusal::BadState("a release/entries page skips an index"));
            }
            let ev = Accepted { bytes: bytes.clone().into_boxed_slice() };
            self.fold.check(&a, *at, &ev)?;
            self.fold.apply(&ev, *at);
            self.applied.push(ev.digest());
            n += 1;
        }
        Ok(n)
    }
}

/// The page `GET release/entries?after=<after>&per_page=<per_page>` answers: `entries` are the group's committed
/// entries from index `after + 1`, as a member's `/view` pages them from position `after`, with their times; the page
/// is the first `per_page` of them (1 to `ENTRIES_PER_PAGE`), each with its index.
pub fn feed(after: u64, entries: &[(Vec<u8>, Timestamp)], per_page: usize) -> Vec<(Index, &[u8], Timestamp)> {
    entries
        .iter()
        .take(per_page.clamp(1, ENTRIES_PER_PAGE))
        .enumerate()
        .map(|(i, (b, at))| (Index(after + 1 + i as u64), b.as_slice(), *at))
        .collect()
}

/// The edge's answer to `GET release/entries` (`workers/edge/src/release.rs`, `read`): a JSON array of `{"index",
/// "entry", "at"}`, `entry` the stored bytes in standard base64, as `extend` takes them. Anything else is an error,
/// which a reader treats as a failed refresh.
pub fn parse_page(body: &[u8]) -> Result<Vec<(Index, Vec<u8>, Timestamp)>, String> {
    use base64::Engine as _;
    let v: serde_json::Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    let rows = v.as_array().ok_or("not an array of entries")?;
    rows.iter()
        .map(|r| {
            let index = r["index"].as_u64().ok_or("an entry with no index")?;
            let at = r["at"].as_u64().ok_or("an entry with no at")?;
            let b = r["entry"].as_str().ok_or("an entry with no bytes")?;
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(b).map_err(|e| format!("entry {index}: {e}"))?;
            Ok((Index(index), bytes, Timestamp(at)))
        })
        .collect()
}

/// The Secrets Store bindings an agents-account script reads `secret`'s `slot` from, in order (AM3-WP6):
/// `AGENT_APP_KEY_<slot>` or `WORKSPACE_APP_KEY_<slot>`, as the install's `graft-ops` names its slots, then for slot 0
/// the unslotted `AGENT_APP_KEY` or `WORKSPACE_APP_KEY`, which every deploy binds as slot 0. Empty for a secret no
/// agents-account script holds.
pub fn key_bindings(secret: SecretName, slot: u8) -> Vec<String> {
    let base = match secret {
        SecretName::AgentsAppKey => "AGENT_APP_KEY",
        SecretName::WorkspaceAppKey => "WORKSPACE_APP_KEY",
        _ => return Vec::new(),
    };
    let mut out = vec![format!("{base}_{slot}")];
    if slot == 0 {
        out.push(base.into());
    }
    out
}

/// The header `graft-agents-front` sets on each request it forwards to `graft-controller` while its view is caught up,
/// and removes from every other: `{"agent": <slot>, "workspace": <slot>}`, the active slots of `AgentsAppKey` and
/// `WorkspaceAppKey`, so the App JWT of a webhook the controller handles outside a `TaskBox` signs with the active key.
pub const KEY_SLOTS_HEADER: &str = "x-graftyard-key-slots";

/// The slot of an App key an agents-account script signs its own App JWTs with, the key it read from that slot, and
/// the last JWT it signed (AM3-WP6). The slot follows a caught-up view's active slot when that changes (`follow`), so
/// a switch reaches the next JWT with no new script version. A JWT the install refused, or a slot whose key cannot be
/// read, moves it to the other slot (`refused`): a cold isolate's view is empty and reads slot 0, and once the old key
/// has left the App's record that read is refused, so it reads the view with the other slot's key instead of never
/// again; a view that last caught up before the switch does not move it back. Any slot change drops the key and the
/// JWT, which an isolate would otherwise keep for its whole life.
#[derive(Clone, Debug)]
pub struct AppKeyCache<K> {
    /// The view's slot `follow` last took.
    seen: u8,
    slot: u8,
    key: Option<K>,
    /// (signed at ms, JWT).
    jwt: Option<(u64, String)>,
}

impl<K> Default for AppKeyCache<K> {
    fn default() -> Self {
        AppKeyCache { seen: 0, slot: 0, key: None, jwt: None }
    }
}

impl<K> AppKeyCache<K> {
    /// The slot whose binding the next key is read from.
    pub fn slot(&self) -> u8 {
        self.slot
    }

    /// Takes the active slot of a view that is `caught_up` (a prefix of the history may predate the switch, so the
    /// caller passes no other) when it differs from the one last taken.
    pub fn follow(&mut self, view_slot: u8) {
        if view_slot != self.seen {
            self.seen = view_slot;
            self.set(view_slot);
        }
    }

    /// `slot`'s binding has no key: the next JWT is signed with the other slot's. A slot already left behind changes
    /// nothing.
    pub fn refused(&mut self, slot: u8) {
        if slot == self.slot {
            self.set(1 - slot.min(1));
        }
    }

    /// The install refused `jwt` (401): when it is the JWT held, signed with the current slot's key, the next one is
    /// signed with the other slot's. A JWT signed before a slot change (two reads refused at once) changes nothing.
    pub fn refused_jwt(&mut self, jwt: &str) {
        if self.jwt.as_ref().is_some_and(|(_, j)| j == jwt) {
            self.refused(self.slot);
        }
    }

    fn set(&mut self, slot: u8) {
        if slot != self.slot {
            self.slot = slot;
            self.key = None;
            self.jwt = None;
        }
    }

    /// The key read from the current slot, if it is held.
    pub fn key(&self) -> Option<&K> {
        self.key.as_ref()
    }

    pub fn put_key(&mut self, key: K) {
        self.key = Some(key);
    }

    /// The last JWT, while it was signed less than `reuse` ms before `now` with the current slot's key.
    pub fn jwt(&self, now: u64, reuse: u64) -> Option<String> {
        self.jwt.as_ref().filter(|(at, _)| now < at.saturating_add(reuse)).map(|(_, j)| j.clone())
    }

    pub fn put_jwt(&mut self, now: u64, jwt: String) {
        self.jwt = Some((now, jwt));
    }
}

/// The `Cloudflare-Workers-Version-Overrides` value `graft-agents-front` sets on its call to `graft-controller`:
/// `Some` only while the view's `Pointers.controller` is `Some`, so `None` follows the deployment split.
pub fn controller_override(view: &AgentsReleaseView, controller_script: &str) -> Option<String> {
    view.controller().map(|v| version_override(controller_script, v))
}

/// `graft-agents-front`'s `CONTROLLER_DEFAULT` for a `graft-controller` deployment of `split` (DECISIONS
/// "`controller-default`"): while no version serves 100%, the roll's N, the version serving the larger share; `None`
/// once one version serves 100%, at the roll's 100% step, an undo's or `Abort`'s return, and with no roll. The agents
/// `graft-ops` sets it on `graft-agents-front` before it deploys a split that needs it, removes it after the deploy
/// that ends one, and reads no controller deployment while the front's value differs, so no step of the intent
/// commits until the front carries what the deployment needs.
pub fn controller_default(split: &[(VersionId, u8)]) -> Option<VersionId> {
    if split.iter().any(|(_, p)| *p == 100) {
        return None;
    }
    split.iter().max_by_key(|(_, p)| *p).map(|(v, _)| *v)
}

/// `graft-agents-front`'s variable that carries `controller_default`.
pub const CONTROLLER_DEFAULT: &str = "CONTROLLER_DEFAULT";

/// The `CONTROLLER_DEFAULT` a version of `graft-agents-front` carries: `source` is the `result` of the versions API's
/// read of it.
pub fn front_default(source: &serde_json::Value) -> Option<VersionId> {
    source["resources"]["bindings"]
        .as_array()?
        .iter()
        .find(|b| b["name"] == CONTROLLER_DEFAULT)
        .and_then(|b| b["text"].as_str()?.parse().ok())
}

/// The bindings of a `graft-agents-front` settings change from `source`'s (the deployed version's, as
/// `front_default` reads it) to `default`: every other binding as `source` holds it, so a secret keeps its value.
pub fn front_bindings(source: &serde_json::Value, default: Option<VersionId>) -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = source["resources"]["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["name"] != CONTROLLER_DEFAULT)
        .cloned()
        .collect();
    if let Some(v) = default {
        out.push(serde_json::json!({ "type": "plain_text", "name": CONTROLLER_DEFAULT, "text": v.to_string() }));
    }
    out
}

/// The version `graft-agents-front` pins a forwarded request to, or `None` for the deployment's split:
/// - `default`, the front's `CONTROLLER_DEFAULT`, while the view is not `caught_up`: a view that is a prefix of the
///   history, such as a cold isolate's first read that ran out of time after its full pages, may hold a pointer or a
///   roll that a later entry ended, so it routes nothing (LM-3 r1, OPEN-QUESTIONS A56);
/// - else `Pointers.controller` while it is set;
/// - else nothing while the view holds a `ControllerRoll` running or halted, whose split is the canary;
/// - else `default`: an isolate that has never read a view, or whose view predates the roll, pins N and never follows
///   the split to N+1 (LF-7 r1, OPEN-QUESTIONS A53).
pub fn controller_pin(view: &AgentsReleaseView, default: Option<VersionId>) -> Option<VersionId> {
    if !view.caught_up() {
        return default;
    }
    if let Some(v) = view.controller() {
        return Some(v);
    }
    let canary = view.fold.current.as_deref().is_some_and(|c| {
        matches!(c.intent.intent, crate::Intent::ControllerRoll { .. })
            && matches!(c.state, crate::IntentState::Running { .. } | crate::IntentState::Halted { .. })
    });
    if canary { None } else { default }
}
