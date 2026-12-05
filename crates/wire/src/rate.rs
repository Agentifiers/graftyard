//! Rate-limit headers and the `/rate_limit` body (`design/SHARED.md`, "Cross-cutting conventions": "GHES rate limits are
//! off by default in BYOC and self-hosted, and on in managed"; `rest:rate-limit`; `research/wire-census.md` #18 and
//! #19). The counts come from the `RateCounter` objects (`design/DESIGN.md`, Shape, Identity; M7-WP3).
//!
//! - **Rendering.** `RateLimits` renders the headers and `/rate_limit` for whatever windows it is given.
//! - **The key and its limits.** `RateKey` names one `RateCounter` object, and `RateKey::limit` gives GitHub's
//!   numbers (`design/SHARED.md`, "Public service concerns"; `research/wire-census.md` #18). Every window is aligned
//!   to an offset hashed from the key (`RateKey::window_start`), so every isolate computes the same window without
//!   asking the counter, and keys' resets are spread over the hour.
//! - **The counter.** `Counter` holds, per resource and window, each isolate's cumulative count, and the window total
//!   is their sum. A flush carries cumulative counts, so a resent flush adds nothing and a counter that lost its
//!   storage rebuilds the total from the isolates' next flushes; only the counts of isolates that died with it are
//!   refunded, within one window.
//! - **The isolate.** `Isolate` admits a key's request against its view: the counter's total at its last answer plus
//!   what it admitted since. It awaits the counter on a key's first request in a window, and again before it would
//!   hold `RATE_FLUSH` unanswered requests, and flushes in the background once `FLUSH_EVERY_MS` has passed. So past
//!   the limit each isolate admits at most `RATE_FLUSH` more before an answer stops it. A flush that fails counts
//!   locally against the full limit, and the isolate asks again after `DOWN_FOR_MS`.

use std::collections::{BTreeMap, HashMap};

use graftyard_types::{AccountId, DbId, NetworkId, RepoId};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// One resource's window as a `RateCounter` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub limit: u64,
    pub used: u64,
    /// Epoch seconds.
    pub reset: u64,
}

impl Window {
    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }
}

/// `None` when limits are off, as on a default GHES: then no response carries `x-ratelimit-*` and `/rate_limit`
/// answers 404 "Rate limiting is not enabled." [doc: GHES 3.22 lists 404 for `GET /rate_limit`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RateLimits {
    Off,
    /// The windows by resource name (`core`, `graphql`, `search`, ...), `core` first.
    On(Vec<(&'static str, Window)>),
}

impl RateLimits {
    /// The headers a response in `resource` carries.
    pub fn headers(&self, resource: &str) -> Vec<(&'static str, String)> {
        let RateLimits::On(w) = self else { return Vec::new() };
        let Some((name, w)) = w.iter().find(|(n, _)| *n == resource).or(w.first()) else { return Vec::new() };
        vec![
            ("x-ratelimit-limit", w.limit.to_string()),
            ("x-ratelimit-remaining", w.remaining().to_string()),
            ("x-ratelimit-reset", w.reset.to_string()),
            ("x-ratelimit-used", w.used.to_string()),
            ("x-ratelimit-resource", (*name).to_owned()),
        ]
    }

    /// `GET /rate_limit`'s status and body. Version `2026-03-10` drops `rate` (`research/wire-census.md` #13); the
    /// pinned GHES 3.22 description, which is the `2022-11-28` shape, requires it.
    pub fn body(&self, v2026: bool) -> (u16, Value) {
        let RateLimits::On(w) = self else {
            return (404, crate::reply::basic_error(404, "Rate limiting is not enabled.", "rest/rate-limit"));
        };
        let one =
            |w: &Window| json!({ "limit": w.limit, "remaining": w.remaining(), "reset": w.reset, "used": w.used });
        let resources: serde_json::Map<String, Value> = w.iter().map(|(n, w)| ((*n).to_owned(), one(w))).collect();
        let mut body = json!({ "resources": resources });
        if !v2026 && let Some((_, core)) = w.first() {
            body["rate"] = one(core);
        }
        (200, body)
    }
}

/// Requests per isolate and key between flushes (`design/DESIGN.md`, Shape, Identity, `RATE_FLUSH`) [guess]. An isolate
/// never holds more than this many unanswered requests of a key, so it admits at most this many past the limit.
pub const RATE_FLUSH: u64 = 20;
/// An isolate flushes a key whose count moved at least this often, beside a request (`RATE_FLUSH`'s "or 1 s").
pub const FLUSH_EVERY_MS: u64 = 1_000;
/// After a flush fails, the isolate counts locally against the full limit for this long before it asks again [guess].
pub const DOWN_FOR_MS: u64 = 5_000;
/// Keys one isolate tracks before it drops the ones whose windows ended [guess].
pub const MAX_KEYS: usize = 4_096;

/// What a `RateCounter` object counts (`design/DESIGN.md`, Shape, Identity, `RateKey`). `Ip` is the source address,
/// the /64 for IPv6 (`design/SHARED.md`, "Public service concerns").
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RateKey {
    User(AccountId),
    /// An App installation's id.
    Installation(DbId),
    /// A job's `GITHUB_TOKEN`, per repository.
    JobToken(RepoId),
    /// A minted agent token, by its hash (`design/AGENT-LAYER.md`, A1.12; M7-WP14 keys `AgentApp` installations so).
    Token([u8; 32]),
    Ip(IpPrefix),
    /// A repository owner's push caps (`design/DESIGN.md`, Failure modes, pack buckets, noisy-tenant; M7-WP14): the
    /// `push_bytes` window and the push leases of every repository the account owns.
    Account(AccountId),
    /// A network's push caps, likewise.
    Network(NetworkId),
    /// Managed (`MANAGED=on`): an anonymous caller's git negotiations, by source address, apart from its REST window,
    /// with its concurrent-negotiation leases (`ANON_GIT_HOUR`, `ANON_GIT_CONCURRENT`).
    Git(IpPrefix),
    /// Managed: signups from one source address (`SIGNUP_IP_HOUR`).
    Signup(IpPrefix),
    /// Managed: signups from one autonomous system (`SIGNUP_ASN_HOUR`).
    SignupAsn(u32),
    /// Managed: repositories created and forked into one owner, each a write to the owner's `Authz` chain
    /// (`CREATES_HOUR`).
    Creates(AccountId),
}

/// Managed mode's public-service limits (`design/SHARED.md`, "Public service concerns"), each counted in its key's
/// hour window (`Resource::Core`'s), all [guess]. Anonymous git: negotiations an hour and at once per address.
pub const ANON_GIT_HOUR: u64 = 600;
pub const ANON_GIT_CONCURRENT: u32 = 8;
/// Signups an hour per source address and per autonomous system.
pub const SIGNUP_IP_HOUR: u64 = 5;
pub const SIGNUP_ASN_HOUR: u64 = 100;
/// Repository creations and forks an hour per owner.
pub const CREATES_HOUR: u64 = 50;
/// An account is new for its first 24 hours, and its content limits are these, per minute and per hour, against
/// GitHub's 80 and 500.
pub const NEW_ACCOUNT_MS: u64 = 24 * 3_600_000;
pub const NEW_CONTENT_MINUTE: u64 = 20;
pub const NEW_CONTENT_HOUR: u64 = 100;

/// The content limits (per minute, per hour) of an account created at `created_ms`: reduced while it is new, under
/// managed mode, and GitHub's otherwise. An account with no recorded creation is not new; one created ahead of this
/// clock is.
pub fn content_limits(created_ms: Option<u64>, now_ms: u64) -> (u64, u64) {
    match created_ms {
        Some(t) if now_ms.saturating_sub(t) < NEW_ACCOUNT_MS => (NEW_CONTENT_MINUTE, NEW_CONTENT_HOUR),
        _ => (80, 500),
    }
}

/// Whether a REST request (`Endpoint::Rest`'s path) is a content-creating write: one the edge serves by committing an
/// issue-family command (`commit_issue`), which counts against the content limits where it is served. A managed front
/// counts these itself before it sends them to a cell, whose edge runs with rate limits off, so a caller has one
/// content window across cells (`decisions/DECISIONS.md`, "`front-content`"). The table follows the edge's routes:
/// a new route that commits through `commit_issue` joins it. `graftyard-insights`' route is the agent API's, never
/// counted here, as A1.12 exempts it.
pub fn content_rest(method: &str, path: &str) -> bool {
    let segs: Vec<&str> = path.trim_end_matches('/').split('/').skip(1).collect();
    match segs.as_slice() {
        ["user", "repos"] | ["orgs", _, "repos"] => method == "POST",
        ["user", "repository_invitations", _] => matches!(method, "PATCH" | "DELETE"),
        ["repos", _, _, tail @ ..] | ["repositories", _, tail @ ..] => repo_content(method, tail),
        _ => false,
    }
}

/// Whether a GraphQL mutation's root `field`, with its `input`, is a content-creating write: one the edge plans as an
/// issue-family command, or `createRepository`. An approving review is not counted: the edge exempts one that writes
/// `AgentGate` (A1.12), which the front cannot tell from the request, so the front errs toward the exemption.
pub fn content_graphql(field: &str, input: Option<&serde_json::Value>) -> bool {
    match field {
        "addPullRequestReview" => {
            input.and_then(|i| i.get("event")).and_then(serde_json::Value::as_str) != Some("APPROVE")
        }
        "createIssue"
        | "createPullRequest"
        | "createRepository"
        | "addComment"
        | "updateIssue"
        | "updatePullRequest"
        | "markPullRequestReadyForReview"
        | "convertPullRequestToDraft"
        | "addLabelsToLabelable"
        | "removeLabelsFromLabelable"
        | "addAssigneesToAssignable"
        | "removeAssigneesFromAssignable"
        | "replaceActorsForAssignable" => true,
        _ => false,
    }
}

/// `content_rest` for the segments after `/repos/{o}/{r}` or `/repositories/{id}`.
fn repo_content(method: &str, tail: &[&str]) -> bool {
    let protection = match tail {
        ["branches", b @ .., "protection"] if !b.is_empty() => matches!(method, "PUT" | "DELETE"),
        ["branches", b @ .., "protection", "required_signatures"] if !b.is_empty() => {
            matches!(method, "POST" | "DELETE")
        }
        _ => false,
    };
    protection
        || matches!(
            (method, tail),
            ("PATCH" | "DELETE", [])
                | (
                    "POST",
                    ["issues"]
                        | ["pulls"]
                        | ["labels"]
                        | ["milestones"]
                        | ["releases"]
                        | ["check-runs"]
                        | ["hooks"]
                        | ["statuses", _]
                        | ["issues", _, "comments"]
                        | ["pulls", _, "comments"]
                        | ["actions", "variables"]
                        | ["environments", _, "variables"]
                )
                | (
                    "PATCH" | "DELETE",
                    ["labels", _]
                        | ["milestones", _]
                        | ["releases", _]
                        | ["hooks", _]
                        | ["issues", "comments", _]
                        | ["actions", "variables", _]
                        | ["environments", _, "variables", _]
                )
                | ("DELETE", ["releases", "assets", _] | ["invitations", _])
                | ("PATCH", ["issues", _])
                | ("POST" | "DELETE", ["issues", _, "assignees"])
                | (
                    "PUT" | "DELETE",
                    ["issues", _, "lock"]
                        | ["collaborators", _]
                        | ["actions", "secrets", _]
                        | ["environments", _, "secrets", _]
                )
                | ("POST" | "PUT" | "DELETE", ["issues", _, "labels"] | ["issues", _, "labels", _])
        )
}

/// An IPv4 address, or an IPv6 address's /64, in canonical text.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IpPrefix(Box<str>);

impl IpPrefix {
    pub fn parse(s: &str) -> Option<IpPrefix> {
        match s.trim().parse::<std::net::IpAddr>().ok()? {
            std::net::IpAddr::V4(a) => Some(IpPrefix(a.to_string().into())),
            std::net::IpAddr::V6(a) => {
                let mut seg = a.segments();
                seg[4..].fill(0);
                Some(IpPrefix(format!("{}/64", std::net::Ipv6Addr::from(seg)).into()))
            }
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The resources a key's requests count against. GitHub's `/rate_limit` lists more; these are the ones a request
/// spends (`rest:rate-limit`: the pinned overview requires `core` and `search`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resource {
    Core,
    Search,
    Graphql,
    /// GitHub's secondary limit on content-creating requests: 80 a minute and 500 an hour (`design/SHARED.md`,
    /// "Public service concerns"). Counted only for issue-family writes, and listed in no `/rate_limit` body, as
    /// GitHub lists none.
    ContentMinute,
    ContentHour,
    /// Pack bytes pushed to an account's or a network's repositories in a minute, against its `PUSH_CAPS` cap.
    PushBytes,
}

impl Resource {
    /// The resources `/rate_limit` lists.
    pub const ALL: [Resource; 3] = [Resource::Core, Resource::Search, Resource::Graphql];
    /// Every resource a counter holds.
    pub const COUNTED: [Resource; 6] = [
        Resource::Core,
        Resource::Search,
        Resource::Graphql,
        Resource::ContentMinute,
        Resource::ContentHour,
        Resource::PushBytes,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Resource::Core => "core",
            Resource::Search => "search",
            Resource::Graphql => "graphql",
            Resource::ContentMinute => "content_minute",
            Resource::ContentHour => "content_hour",
            Resource::PushBytes => "push_bytes",
        }
    }

    pub fn parse(s: &str) -> Option<Resource> {
        Resource::COUNTED.into_iter().find(|r| r.name() == s)
    }

    /// The units an isolate may hold unanswered before it awaits the counter: `RATE_FLUSH` requests. Push bytes never
    /// go through an isolate's view: each push asks its counter's `PushLedger` (F298).
    pub fn flush_units(self) -> u64 {
        RATE_FLUSH
    }

    /// The window's length in seconds: an hour, and a minute for search (`research/wire-census.md` #18; GHES 3.22's
    /// search page: "up to 30 requests per minute").
    pub fn window_s(self) -> u64 {
        match self {
            Resource::Search | Resource::ContentMinute | Resource::PushBytes => 60,
            Resource::Core | Resource::Graphql | Resource::ContentHour => 3_600,
        }
    }

    /// The resource a REST path spends, `None` for `/rate_limit`, which "does not count against" the limit.
    pub fn of_rest(path: &str) -> Option<Resource> {
        match path.trim_end_matches('/') {
            "/rate_limit" => None,
            p if p == "/search" || p.starts_with("/search/") => Some(Resource::Search),
            _ => Some(Resource::Core),
        }
    }
}

impl RateKey {
    /// The `RateCounter` object's name.
    pub fn name(&self) -> String {
        match self {
            RateKey::User(a) => format!("rate:user:{}", a.0.0),
            RateKey::Installation(i) => format!("rate:installation:{}", i.0),
            RateKey::JobToken(r) => format!("rate:job:{}", r.0.0),
            RateKey::Token(h) => format!("rate:token:{}", h.iter().map(|b| format!("{b:02x}")).collect::<String>()),
            RateKey::Ip(p) => format!("rate:ip:{}", p.0),
            RateKey::Account(a) => format!("rate:account:{}", a.0.0),
            RateKey::Network(n) => format!("rate:network:{}", n.0.0),
            RateKey::Git(p) => format!("rate:git:{}", p.0),
            RateKey::Signup(p) => format!("rate:signup:{}", p.0),
            RateKey::SignupAsn(n) => format!("rate:signup-asn:{n}"),
            RateKey::Creates(a) => format!("rate:creates:{}", a.0.0),
        }
    }

    /// GitHub's limit for this key and resource, `None` where the resource is not served to it (GraphQL needs
    /// authentication). Anonymous: 60 an hour and 10 searches a minute; a user, an installation, or a minted token:
    /// 5,000 an hour, 30 searches a minute, and 5,000 GraphQL points an hour, one a request [inference: point costs
    /// are not computed]; a job's `GITHUB_TOKEN`: 1,000 an hour per repository (`design/SHARED.md`, "Public service
    /// concerns"; GHES 3.22's search page).
    /// Content-creating requests: 80 a minute and 500 an hour for every authenticated key. An `Account` or `Network`
    /// key has no GitHub limit; its `push_bytes` cap comes from `PUSH_CAPS` (`PushCaps`). A managed key counts only its
    /// hour window, in `Core`.
    pub fn limit(&self, r: Resource) -> Option<u64> {
        let anon = matches!(self, RateKey::Ip(_));
        let managed = match self {
            RateKey::Account(_) | RateKey::Network(_) => return None,
            RateKey::Git(_) => ANON_GIT_HOUR,
            RateKey::Signup(_) => SIGNUP_IP_HOUR,
            RateKey::SignupAsn(_) => SIGNUP_ASN_HOUR,
            RateKey::Creates(_) => CREATES_HOUR,
            _ => 0,
        };
        if managed > 0 {
            return (r == Resource::Core).then_some(managed);
        }
        match r {
            Resource::Core if anon => Some(60),
            Resource::Core if matches!(self, RateKey::JobToken(_)) => Some(1_000),
            Resource::Core => Some(5_000),
            Resource::Search => Some(if anon { 10 } else { 30 }),
            Resource::Graphql => (!anon).then_some(5_000),
            Resource::ContentMinute => (!anon).then_some(80),
            Resource::ContentHour => (!anon).then_some(500),
            Resource::PushBytes => None,
        }
    }

    /// The start, in epoch seconds, of the window holding `now_s`. Windows are aligned to an offset hashed from the
    /// key, so every isolate names the same window with no call, and keys' resets spread over the window.
    pub fn window_start(&self, r: Resource, now_s: u64) -> u64 {
        window_start(&self.name(), r, now_s)
    }
}

/// `RateKey::window_start` by the key's object name, which is all a `RateCounter` object knows of its key.
pub fn window_start(name: &str, r: Resource, now_s: u64) -> u64 {
    let len = r.window_s();
    let h = Sha256::digest(name.as_bytes());
    let off = u64::from_be_bytes(h[..8].try_into().expect("8 bytes")) % len;
    if now_s < off { off.saturating_sub(len) } else { (now_s - off) / len * len + off }
}

/// One resource's count in one window, as an isolate sends it and a counter answers it: `own` is the isolate's count
/// since the window began, `total` the counter's sum over every isolate.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Count {
    pub resource: String,
    pub window: u64,
    pub own: u64,
}

/// A flush to a key's `RateCounter`: the isolate and its cumulative count in each resource's window.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Flush {
    pub isolate: String,
    pub counts: Vec<Count>,
}

/// The counter's answer to a flush: each resource window's total over every isolate.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Total {
    pub resource: String,
    pub window: u64,
    pub total: u64,
}

/// What `Isolate::admit` decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admit {
    /// Admitted and counted; the window as this request sees it.
    Yes(Window),
    /// Refused: the window is spent.
    No(Window),
    /// Ask the counter first (`Isolate::flush`, then `answered` or `failed`), then admit again.
    Ask,
    /// The resource is not counted for this key.
    Uncounted,
}

#[derive(Clone, Debug, Default)]
struct State {
    window: u64,
    answered: bool,
    /// The counter's total at its newest answer, which includes `acked` of this isolate's own.
    base: u64,
    acked: u64,
    own: u64,
    /// The highest `own` sent.
    sent: u64,
    last_flush: u64,
    down_until: u64,
}

impl State {
    fn view(&self) -> u64 {
        self.base + self.own.saturating_sub(self.acked)
    }
}

/// One isolate's counts for every key it serves (`design/DESIGN.md`, Shape, Identity, `RateCounter`).
#[derive(Debug)]
pub struct Isolate {
    id: String,
    keys: HashMap<RateKey, BTreeMap<Resource, State>>,
}

impl Isolate {
    /// `id` is random per isolate, so two isolates' counts never merge.
    pub fn new(id: String) -> Isolate {
        Isolate { id, keys: HashMap::new() }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    fn state(&mut self, key: &RateKey, r: Resource, now_ms: u64) -> &mut State {
        if self.keys.len() >= MAX_KEYS && !self.keys.contains_key(key) {
            let now_s = now_ms / 1_000;
            self.keys.retain(|k, m| m.iter().any(|(r, s)| k.window_start(*r, now_s) == s.window));
            if self.keys.len() >= MAX_KEYS {
                self.keys.clear();
            }
        }
        let w = key.window_start(r, now_ms / 1_000);
        let s = self.keys.entry(key.clone()).or_default().entry(r).or_default();
        if s.window != w {
            *s = State { window: w, ..State::default() };
        }
        s
    }

    /// Admits one request of `key` in `r` at `now_ms`, counting it on `Yes`.
    pub fn admit(&mut self, key: &RateKey, r: Resource, now_ms: u64) -> Admit {
        let Some(limit) = key.limit(r) else { return Admit::Uncounted };
        self.admit_n(key, r, limit, 1, now_ms)
    }

    /// `admit` against `limit` with weight `n`: a window with room counts `n`; `n == 0` only checks it. Asks the counter
    /// first on the key's first request in the window and once `Resource::flush_units` are unanswered.
    pub fn admit_n(&mut self, key: &RateKey, r: Resource, limit: u64, n: u64, now_ms: u64) -> Admit {
        let s = self.state(key, r, now_ms);
        let reset = s.window + r.window_s();
        let down = now_ms < s.down_until;
        if !down && (!s.answered || s.own - s.acked >= r.flush_units()) {
            return Admit::Ask;
        }
        let used = s.view();
        if used >= limit {
            return Admit::No(Window { limit, used, reset });
        }
        s.own += n;
        Admit::Yes(Window { limit, used: used + n, reset })
    }

    /// Takes back one admitted request that does not count (a `304`), if no flush has carried it yet.
    pub fn release(&mut self, key: &RateKey, r: Resource, now_ms: u64) {
        let s = self.state(key, r, now_ms);
        if s.own > s.sent.max(s.acked) {
            s.own -= 1;
        }
    }

    /// The flush that carries every resource of `key`, including `ask`'s current window even if nothing counted.
    pub fn flush(&mut self, key: &RateKey, ask: &[Resource], now_ms: u64) -> Flush {
        for r in ask {
            self.state(key, *r, now_ms);
        }
        let now_s = now_ms / 1_000;
        let mut counts = Vec::new();
        for (r, s) in self.keys.get_mut(key).into_iter().flatten() {
            if s.window != key.window_start(*r, now_s) {
                continue;
            }
            s.sent = s.sent.max(s.own);
            s.last_flush = now_ms;
            counts.push(Count { resource: r.name().to_owned(), window: s.window, own: s.own });
        }
        Flush { isolate: self.id.clone(), counts }
    }

    /// A flush to send beside a request: once `FLUSH_EVERY_MS` has passed since the last one, or half of
    /// `RATE_FLUSH` is unsent, while some count moved and the counter answers.
    pub fn flush_due(&mut self, key: &RateKey, now_ms: u64) -> Option<Flush> {
        let due = self.keys.get(key)?.iter().any(|(r, s)| {
            s.own > s.sent
                && now_ms >= s.down_until
                && (now_ms >= s.last_flush + FLUSH_EVERY_MS || s.own - s.sent >= r.flush_units() / 2)
        });
        due.then(|| self.flush(key, &[], now_ms))
    }

    /// The counter answered `f` with `totals`. An answer older than one already applied changes nothing.
    pub fn answered(&mut self, key: &RateKey, f: &Flush, totals: &[Total]) {
        let Some(m) = self.keys.get_mut(key) else { return };
        for c in &f.counts {
            let Some(s) = Resource::parse(&c.resource).and_then(|r| m.get_mut(&r)) else { continue };
            let Some(t) = totals.iter().find(|t| t.resource == c.resource && t.window == c.window) else { continue };
            if s.window != c.window || c.own < s.acked {
                continue;
            }
            s.answered = true;
            s.down_until = 0;
            s.acked = c.own;
            s.base = s.base.max(t.total);
        }
    }

    /// The flush `f` got no answer: count locally against the full limit for `DOWN_FOR_MS`.
    pub fn failed(&mut self, key: &RateKey, f: &Flush, now_ms: u64) {
        let Some(m) = self.keys.get_mut(key) else { return };
        for c in &f.counts {
            if let Some(s) = Resource::parse(&c.resource).and_then(|r| m.get_mut(&r)) {
                s.down_until = now_ms + DOWN_FOR_MS;
            }
        }
    }

    /// Requests of `key` this isolate admitted that no counter answer has acknowledged, over every resource.
    pub fn unflushed(&self, key: &RateKey) -> u64 {
        self.keys.get(key).map_or(0, |m| m.values().map(|s| s.own - s.acked.min(s.own)).sum())
    }

    /// Every counted resource's window for `key` as this isolate sees it, `core` first: `/rate_limit`'s body.
    pub fn windows(&mut self, key: &RateKey, now_ms: u64) -> Vec<(&'static str, Window)> {
        let mut out = Vec::new();
        for r in Resource::ALL {
            let Some(limit) = key.limit(r) else { continue };
            let s = self.state(key, r, now_ms);
            out.push((r.name(), Window { limit, used: s.view().min(limit), reset: s.window + r.window_s() }));
        }
        out
    }
}

/// How long a push lease lasts unreleased [guess: the push's 180 s deadline and a margin], so an isolate that dies
/// mid-push frees its slot within this.
pub const PUSH_LEASE_MS: u64 = 200_000;

/// One capped push's ask of an account's or a network's `RateCounter` (`POST /push`, F298): its lease id, the edge
/// isolate that sent it, the byte cap and the bytes it declares (its `Content-Length`), and the lease cap. `check`
/// only reads the byte window (the receive-pack advertisement), taking nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PushAsk {
    pub id: String,
    #[serde(default)]
    pub isolate: String,
    #[serde(default)]
    pub bytes: Option<u64>,
    #[serde(default)]
    pub want: Option<u64>,
    #[serde(default)]
    pub pushes: Option<u32>,
    #[serde(default)]
    pub check: bool,
}

/// The counter's answer to a `PushAsk`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PushAnswer {
    /// Admitted: the bytes reserved for it in the window, and the window's bytes with them.
    Admitted { reserved: u64, used: u64 },
    /// The byte window is spent; `reset` in epoch seconds.
    Bytes { used: u64, reset: u64 },
    /// The lease cap is full, with `held` live.
    Pushes { held: usize },
}

/// One push's bytes in a counter's byte window: reserved at admission, set to what was read once the push ended.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Reserved {
    pub window: u64,
    pub bytes: u64,
    pub isolate: String,
    pub done: bool,
}

/// A `RateCounter`'s push state for its key (`decisions/DECISIONS.md`, "`push-caps`", revised for F298): the leases,
/// and each push's bytes in the current and previous byte window. A push is admitted only while its window's bytes,
/// reservations included, are under the cap, and reserves its declared bytes, or, declaring none, the rest of the
/// window's budget until it ends. So a window admits at most the cap plus one push, however many isolates push, and the
/// counter's answer is the only view: no isolate admits on bytes it has not reserved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PushLedger {
    pub leases: Leases,
    pub pushes: BTreeMap<String, Reserved>,
}

impl PushLedger {
    /// The bytes in `window`, reservations included.
    pub fn used(&self, window: u64) -> u64 {
        self.pushes.values().filter(|r| r.window == window).map(|r| r.bytes).sum()
    }

    /// Admits `a` for the key named `key` at `now_ms`. The byte window is checked first, then the lease is taken, then
    /// the bytes are reserved, all in one call, so a refused push holds nothing. A retried ask (same `id`) answers as
    /// the first did and counts nothing twice.
    pub fn admit(&mut self, key: &str, a: &PushAsk, now_ms: u64) -> PushAnswer {
        let w = window_start(key, Resource::PushBytes, now_ms / 1_000);
        self.prune(w);
        if let Some(r) = self.pushes.get(&a.id).filter(|_| !a.check) {
            let reserved = r.bytes;
            if let Some(max) = a.pushes {
                let _ = self.leases.hold(&a.id, max, now_ms, PUSH_LEASE_MS);
            }
            return PushAnswer::Admitted { reserved, used: self.used(w) };
        }
        let used = self.used(w);
        if let Some(cap) = a.bytes
            && used >= cap
        {
            return PushAnswer::Bytes { used, reset: w + Resource::PushBytes.window_s() };
        }
        if a.check {
            return PushAnswer::Admitted { reserved: 0, used };
        }
        if let Some(max) = a.pushes
            && let Err(held) = self.leases.hold(&a.id, max, now_ms, PUSH_LEASE_MS)
        {
            return PushAnswer::Pushes { held };
        }
        let reserved = match a.bytes {
            None => 0,
            Some(cap) => a.want.unwrap_or(cap - used),
        };
        self.pushes
            .insert(a.id.clone(), Reserved { window: w, bytes: reserved, isolate: a.isolate.clone(), done: false });
        PushAnswer::Admitted { reserved, used: used + reserved }
    }

    /// Push `id` ended having read `bytes`: its reservation becomes that, in the window it was admitted in, and its
    /// lease goes back. A push that reserved nothing (refused, or uncapped bytes) only gives its lease back.
    pub fn done(&mut self, id: &str, bytes: u64) {
        if let Some(r) = self.pushes.get_mut(id) {
            r.bytes = bytes;
            r.done = true;
        }
        self.leases.release(id);
    }

    /// Keeps the pushes of the window at `w` and the one before it.
    fn prune(&mut self, w: u64) {
        let len = Resource::PushBytes.window_s();
        self.pushes.retain(|_, r| r.window + len >= w);
    }
}

/// One account's or network's push caps (`design/DESIGN.md`, Failure modes, pack buckets, noisy-tenant): pack bytes a
/// minute and pushes in flight. `None` is no cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cap {
    #[serde(default)]
    pub bytes: Option<u64>,
    #[serde(default)]
    pub pushes: Option<u32>,
}

/// The edge's `PUSH_CAPS` variable (`decisions/DECISIONS.md`, "`push-caps`"): `{"default": Cap, "<owner login>": Cap,
/// "network": Cap, "net:<id>": Cap}`. An owner's entry replaces `default` for the repositories that account owns, and
/// `net:<id>` replaces `network` for that network. Unset, every cap is `None` and the edge counts nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PushCaps {
    default: Cap,
    network: Cap,
    by_login: BTreeMap<String, Cap>,
    by_network: BTreeMap<u64, Cap>,
}

impl PushCaps {
    pub fn parse(s: &str) -> Result<PushCaps, String> {
        let m: BTreeMap<String, Cap> = serde_json::from_str(s).map_err(|e| format!("PUSH_CAPS: {e}"))?;
        let mut c = PushCaps::default();
        for (k, v) in m {
            match k.as_str() {
                "default" => c.default = v,
                "network" => c.network = v,
                _ => match k.strip_prefix("net:") {
                    Some(n) => {
                        c.by_network.insert(n.parse().map_err(|_| format!("PUSH_CAPS: bad key {k:?}"))?, v);
                    }
                    None => {
                        c.by_login.insert(k.to_ascii_lowercase(), v);
                    }
                },
            }
        }
        Ok(c)
    }

    pub fn account(&self, login: &str) -> Cap {
        self.by_login.get(&login.to_ascii_lowercase()).copied().unwrap_or(self.default)
    }

    pub fn network(&self, net: NetworkId) -> Cap {
        u64::try_from(net.0.0).ok().and_then(|n| self.by_network.get(&n)).copied().unwrap_or(self.network)
    }
}

/// Which cap a push met, for its refusal: the account or network, the cap, and what the window or the leases held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapHit {
    Bytes { scope: String, cap: u64, used: u64, retry_s: u64 },
    Pushes { scope: String, cap: u32 },
}

impl CapHit {
    /// The refusal's lines: which cap, whose, and who pushed, so the pusher sees whose cap it was.
    pub fn lines(&self, pusher: &str) -> Vec<String> {
        match self {
            CapHit::Bytes { scope, cap, used, retry_s } => vec![
                format!(
                    "Push refused: {scope} is over its push cap of {} a minute ({} pushed in this minute).",
                    mib(*cap),
                    mib(*used)
                ),
                format!("Pushed by {pusher}. Retry after {retry_s} s, or ask an admin to raise the cap."),
            ],
            CapHit::Pushes { scope, cap } => vec![
                format!("Push refused: {scope} already has {cap} pushes in flight, its cap."),
                format!("Pushed by {pusher}. Retry once one of them finishes."),
            ],
        }
    }

    /// The `ng` reason, one short line.
    pub fn reason(&self) -> String {
        match self {
            CapHit::Bytes { scope, cap, .. } => format!("push cap: {scope} over {} a minute", mib(*cap)),
            CapHit::Pushes { scope, cap } => format!("push cap: {scope} at {cap} pushes in flight"),
        }
    }

    pub fn retry_s(&self) -> u64 {
        match self {
            CapHit::Bytes { retry_s, .. } => (*retry_s).max(1),
            CapHit::Pushes { .. } => 5,
        }
    }
}

fn mib(b: u64) -> String {
    let m = b as f64 / f64::from(1u32 << 20);
    if m >= 10.0 { format!("{m:.0} MiB") } else { format!("{m:.1} MiB") }
}

/// A `RateCounter`'s push leases: each a lease id and when it lapses. `hold` takes one while fewer than `max` are live,
/// and a lease already held is renewed whatever the count, so a retried hold never counts twice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leases {
    pub live: BTreeMap<String, u64>,
}

impl Leases {
    /// Takes or renews `id` until `now_ms + ttl_ms`; `Err` with the live count when `max` are held by others.
    pub fn hold(&mut self, id: &str, max: u32, now_ms: u64, ttl_ms: u64) -> Result<usize, usize> {
        self.live.retain(|_, until| *until > now_ms);
        if !self.live.contains_key(id) && self.live.len() >= max as usize {
            return Err(self.live.len());
        }
        self.live.insert(id.to_owned(), now_ms + ttl_ms);
        Ok(self.live.len())
    }

    pub fn release(&mut self, id: &str) {
        self.live.remove(id);
    }
}

/// A counter row a flush changed: (resource, window, isolate, its count).
pub type Row = (String, u64, String, u64);

/// A `RateCounter` object's state: per resource window, each isolate's cumulative count (`design/DESIGN.md`, Shape,
/// Identity). The total is their sum. A count only rises, so a resent or reordered flush changes nothing, and a counter
/// that lost its storage rebuilds each window from the next flush of every isolate still serving the key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counter {
    pub windows: BTreeMap<(String, u64), BTreeMap<String, u64>>,
}

impl Counter {
    /// Applies `f` for `key` at `now_s` and answers each of its windows' totals. A count for a window that is neither
    /// the current one nor the one before it is ignored: an isolate's clock a window ahead or behind adds nothing.
    /// Returns the rows that changed, `(resource, window, isolate, own)`, for the object's storage.
    pub fn apply(&mut self, key: &str, f: &Flush, now_s: u64) -> (Vec<Total>, Vec<Row>) {
        let (mut totals, mut changed) = (Vec::new(), Vec::new());
        for c in &f.counts {
            let Some(r) = Resource::parse(&c.resource) else { continue };
            let now = window_start(key, r, now_s);
            if c.window != now && c.window + r.window_s() != now {
                continue;
            }
            let w = self.windows.entry((c.resource.clone(), c.window)).or_default();
            let own = w.entry(f.isolate.clone()).or_default();
            if c.own > *own {
                *own = c.own;
                changed.push((c.resource.clone(), c.window, f.isolate.clone(), c.own));
            }
            totals.push(Total { resource: c.resource.clone(), window: c.window, total: w.values().sum() });
        }
        self.prune(key, now_s);
        (totals, changed)
    }

    /// Keeps only each resource's current window and the one before it.
    pub fn prune(&mut self, key: &str, now_s: u64) {
        self.windows.retain(|(res, w), _| {
            Resource::parse(res).is_some_and(|r| *w + r.window_s() >= window_start(key, r, now_s))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_means_no_headers_and_a_404() {
        assert!(RateLimits::Off.headers("core").is_empty());
        assert_eq!(RateLimits::Off.body(false).0, 404);
    }

    #[test]
    fn on_renders_githubs_headers_and_drops_rate_in_2026() {
        let r = RateLimits::On(vec![("core", Window { limit: 5000, used: 12, reset: 99 })]);
        assert_eq!(r.headers("core")[1], ("x-ratelimit-remaining", "4988".to_owned()));
        assert_eq!(r.body(false).1["rate"]["remaining"], 4988);
        assert!(r.body(true).1.get("rate").is_none());
    }

    const IP: fn() -> RateKey = || RateKey::Ip(IpPrefix::parse("203.0.113.9").unwrap());

    #[test]
    fn keys_take_githubs_limits_and_a_v6_address_counts_by_its_64() {
        assert_eq!(IP().limit(Resource::Core), Some(60));
        assert_eq!(IP().limit(Resource::Graphql), None);
        assert_eq!(RateKey::User(AccountId(DbId(7))).limit(Resource::Core), Some(5_000));
        assert_eq!(RateKey::JobToken(RepoId(DbId(7))).limit(Resource::Core), Some(1_000));
        assert_eq!(RateKey::User(AccountId(DbId(7))).limit(Resource::Search), Some(30));
        let a = IpPrefix::parse("2001:db8:1:2:aaaa::1").unwrap();
        assert_eq!(a, IpPrefix::parse("2001:db8:1:2:ffff:1:2:3").unwrap());
        assert_ne!(a, IpPrefix::parse("2001:db8:1:3::1").unwrap());
        assert_eq!(Resource::of_rest("/rate_limit"), None);
        assert_eq!(Resource::of_rest("/search/issues"), Some(Resource::Search));
        assert_eq!(Resource::of_rest("/searchable"), Some(Resource::Core));
    }

    /// Managed mode's keys (`MANAGED=on`): each counts one hour window in `Core` against its own limit, apart from
    /// the address's REST window, and no other resource; a new account's content limits are reduced for exactly its
    /// first 24 hours, and an account with no recorded creation keeps GitHub's.
    #[test]
    fn managed_keys_count_one_hour_window_each_and_a_new_account_is_new_for_24_hours() {
        let ip = || IpPrefix::parse("203.0.113.9").unwrap();
        let (git, signup) = (RateKey::Git(ip()), RateKey::Signup(ip()));
        let (asn, creates) = (RateKey::SignupAsn(13335), RateKey::Creates(AccountId(DbId(7))));
        for (k, limit) in [(&git, 600), (&signup, 5), (&asn, 100), (&creates, 50)] {
            assert_eq!(k.limit(Resource::Core), Some(limit), "{k:?}");
            for r in [Resource::Search, Resource::Graphql, Resource::ContentMinute, Resource::PushBytes] {
                assert_eq!(k.limit(r), None, "{k:?} {r:?}");
            }
        }
        // One address's git, signup and REST windows are three counters.
        let names = [git.name(), signup.name(), RateKey::Ip(ip()).name()];
        assert!(names[0] != names[1] && names[1] != names[2] && names[0] != names[2], "{names:?}");
        assert_ne!(creates.name(), RateKey::Account(AccountId(DbId(7))).name(), "creates is not the push-cap key");
        // The git window admits 600 and refuses the 601st, once the counter answered.
        let (mut i, now) = (Isolate::new("a".into()), 1_800_000_000_000);
        let f = i.flush(&git, &[Resource::Core], now);
        i.answered(&git, &f, &[Total { resource: "core".into(), window: f.counts[0].window, total: 598 }]);
        assert!(matches!(i.admit(&git, Resource::Core, now), Admit::Yes(w) if w.remaining() == 1));
        assert!(matches!(i.admit(&git, Resource::Core, now), Admit::Yes(w) if w.remaining() == 0));
        assert!(matches!(i.admit(&git, Resource::Core, now), Admit::No(_)));
        let day = NEW_ACCOUNT_MS;
        assert_eq!(content_limits(Some(now), now), (20, 100));
        assert_eq!(content_limits(Some(now - day + 1), now), (20, 100));
        assert_eq!(content_limits(Some(now - day), now), (80, 500));
        assert_eq!(content_limits(Some(now + 5_000), now), (20, 100), "created ahead of this clock: new");
        assert_eq!(content_limits(None, now), (80, 500));
    }

    #[test]
    fn every_isolate_names_the_same_window_and_it_turns_at_the_keys_offset() {
        let k = IP();
        let w = k.window_start(Resource::Core, 1_800_000_000);
        assert!(w <= 1_800_000_000 && 1_800_000_000 < w + 3_600);
        assert_eq!(k.window_start(Resource::Core, w + 3_599), w);
        assert_eq!(k.window_start(Resource::Core, w + 3_600), w + 3_600);
    }

    /// A resent or reordered flush adds nothing, and a counter that lost its storage rebuilds the total from the
    /// isolates' next flushes.
    #[test]
    fn a_counter_sums_cumulative_counts_so_a_resend_or_a_lost_counter_double_counts_nothing() {
        let (k, now) = (IP(), 1_800_000_000);
        let w = k.window_start(Resource::Core, now);
        let f =
            |i: &str, own| Flush { isolate: i.into(), counts: vec![Count { resource: "core".into(), window: w, own }] };
        let mut c = Counter::default();
        c.apply(&k.name(), &f("a", 5), now);
        c.apply(&k.name(), &f("b", 3), now);
        let (t, changed) = c.apply(&k.name(), &f("a", 4), now);
        assert_eq!((t[0].total, changed.len()), (8, 0));
        let mut lost = Counter::default();
        lost.apply(&k.name(), &f("a", 5), now);
        assert_eq!(lost.apply(&k.name(), &f("b", 3), now).0[0].total, 8);
        // A window two back, or one ahead of the counter's clock, adds nothing.
        let old =
            Flush { isolate: "c".into(), counts: vec![Count { resource: "core".into(), window: w - 7_200, own: 9 }] };
        assert!(c.apply(&k.name(), &old, now).0.is_empty());
    }

    /// BF-66 (`build/BUILD-PLAN.md`, M7-WP3) in memory: 20 isolates hit one key past its limit in a random order, with
    /// flushes answered late and out of order, and the counter is killed in the middle, once keeping its storage
    /// (an abort) and once losing it. Admitted requests never pass the limit by `RATE_FLUSH` times the isolates, and
    /// no isolate's `remaining` ever overstates by more; after a lost counter, a new isolate takes at most one more
    /// window.
    #[test]
    fn bf66_twenty_isolates_overshoot_by_at_most_rate_flush_each_and_a_kill_refunds_at_most_one_window() {
        for lose in [false, true] {
            for seed in 1..=40u64 {
                let (admitted, refunded) = bf66_run(seed, lose);
                let limit = 60;
                assert!(admitted <= limit + 20 * RATE_FLUSH, "seed {seed} lose {lose}: admitted {admitted}");
                assert!(admitted >= limit, "seed {seed}: the isolates stopped early at {admitted}");
                assert!(refunded <= limit, "seed {seed}: a new isolate took {refunded} after the kill");
            }
        }
    }

    /// One BF-66 run: returns the requests the 20 isolates admitted in the window, and what a 21st isolate admitted
    /// after the counter was killed.
    fn bf66_run(seed: u64, lose: bool) -> (u64, u64) {
        let mut rng = seed;
        let mut next = move |n: u64| {
            rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (rng >> 33) % n
        };
        // A call's latency in steps: mostly short, and one in ten takes up to 1,500 steps, so an isolate keeps serving
        // long after its counter last answered.
        let slow = |next: &mut dyn FnMut(u64) -> u64| if next(10) == 0 { next(1_500) } else { next(40) };
        let k = IP();
        let t0 = k.window_start(Resource::Core, 1_800_000_000) * 1_000 + 10;
        let mut counter = Counter::default();
        let mut isos: Vec<Isolate> = (0..20).map(|i| Isolate::new(format!("i{i}"))).collect();
        // Flushes in flight: (isolate, flush, the step it lands, the step its answer lands, the counter's answer).
        type Flying = (usize, Flush, u64, u64, Option<Vec<Total>>);
        let mut flying: Vec<Flying> = Vec::new();
        let mut waiting = [false; 20];
        let (mut admitted, mut now) = (0u64, t0);
        let true_total = |c: &Counter| c.windows.values().flat_map(|m| m.values()).sum::<u64>();
        for step in 0..6_000u64 {
            now += next(3);
            if step == 3_000 {
                // The kill: in-flight flushes are lost; with `lose`, so is the counter's storage.
                for (i, f, ..) in flying.drain(..) {
                    isos[i].failed(&k, &f, now);
                    waiting[i] = false;
                }
                if lose {
                    counter = Counter::default();
                }
            }
            // Land flushes and answers whose time has come, in any order.
            let mut j = 0;
            while j < flying.len() {
                let (i, f, lands, answers, got) = &mut flying[j];
                if got.is_none() && step >= *lands {
                    *got = Some(counter.apply(&k.name(), f, now / 1_000).0);
                }
                if step >= *answers {
                    let (i, f, _, _, got) = flying.swap_remove(j);
                    isos[i].answered(&k, &f, &got.unwrap_or_default());
                    waiting[i] = false;
                    continue;
                }
                let _ = i;
                j += 1;
            }
            let i = next(20) as usize;
            if waiting[i] {
                continue;
            }
            match isos[i].admit(&k, Resource::Core, now) {
                Admit::Ask => {
                    let f = isos[i].flush(&k, &[Resource::Core], now);
                    let lands = step + 1 + slow(&mut next);
                    flying.push((i, f, lands, lands + slow(&mut next), None));
                    waiting[i] = true;
                }
                Admit::Yes(w) => {
                    admitted += 1;
                    // `remaining` overstates by at most `RATE_FLUSH` for each other isolate.
                    let real = true_total(&counter) + isos.iter().map(|x| x.unflushed(&k)).sum::<u64>();
                    assert!(real.saturating_sub(w.used) <= 20 * RATE_FLUSH, "step {step}: used {} real {real}", w.used);
                    if let Some(f) = isos[i].flush_due(&k, now) {
                        let lands = step + 1 + slow(&mut next);
                        flying.push((i, f, lands, lands + slow(&mut next), None));
                    }
                }
                Admit::No(_) | Admit::Uncounted => {}
            }
        }
        // A new isolate after the kill: it asks the counter once and admits against what it answered.
        let mut fresh = Isolate::new("new".into());
        let mut refunded = 0;
        for _ in 0..200 {
            match fresh.admit(&k, Resource::Core, now) {
                Admit::Ask => {
                    let f = fresh.flush(&k, &[Resource::Core], now);
                    let t = counter.apply(&k.name(), &f, now / 1_000).0;
                    fresh.answered(&k, &f, &t);
                }
                Admit::Yes(_) => refunded += 1,
                _ => break,
            }
        }
        (admitted, refunded)
    }

    #[test]
    fn an_isolate_that_cannot_reach_its_counter_counts_alone_against_the_full_limit_then_asks_again() {
        let (k, now) = (IP(), 1_800_000_000_000);
        let mut i = Isolate::new("a".into());
        assert_eq!(i.admit(&k, Resource::Core, now), Admit::Ask);
        let f = i.flush(&k, &[Resource::Core], now);
        i.failed(&k, &f, now);
        let yes = (0..100).filter(|_| matches!(i.admit(&k, Resource::Core, now + 1), Admit::Yes(_))).count();
        assert_eq!(yes, 60);
        assert_eq!(i.admit(&k, Resource::Core, now + DOWN_FOR_MS), Admit::Ask);
    }

    #[test]
    fn push_caps_take_an_owners_entry_over_the_default_and_unset_caps_nothing() {
        let c = PushCaps::parse(
            r#"{"default": {"bytes": 1000}, "Acme": {"bytes": 50, "pushes": 2}, "network": {"pushes": 9},
                "net:7": {"bytes": 70}}"#,
        )
        .unwrap();
        assert_eq!(c.account("acme"), Cap { bytes: Some(50), pushes: Some(2) });
        assert_eq!(c.account("other"), Cap { bytes: Some(1000), pushes: None });
        assert_eq!(c.network(NetworkId(DbId(7))), Cap { bytes: Some(70), pushes: None });
        assert_eq!(c.network(NetworkId(DbId(8))), Cap { bytes: None, pushes: Some(9) });
        assert_eq!(PushCaps::default().account("acme"), Cap::default());
        assert!(PushCaps::parse(r#"{"net:x": {}}"#).is_err());
        // Account and network keys have no GitHub limit: their only window is the cap the edge passes.
        assert_eq!(RateKey::Account(AccountId(DbId(1))).limit(Resource::Core), None);
        assert_ne!(RateKey::Account(AccountId(DbId(1))).name(), RateKey::Network(NetworkId(DbId(1))).name());
    }

    /// The front's table of content-creating writes ("`front-content`"): each route the edge serves through
    /// `commit_issue`, by name and by id, and none of their reads, of a merge, a fork, a ref write or a route the edge
    /// commits elsewhere. GraphQL: the issue-family mutations and `createRepository`, an approval not.
    #[test]
    fn the_front_counts_the_edges_content_writes_and_nothing_else() {
        for (m, p) in [
            ("POST", "/repos/o/r/labels"),
            ("POST", "/repositories/35184372154368/labels"),
            ("PATCH", "/repos/o/r/labels/bug"),
            ("POST", "/repos/o/r/issues"),
            ("PATCH", "/repos/o/r/issues/4"),
            ("POST", "/repos/o/r/issues/4/comments"),
            ("PATCH", "/repos/o/r/issues/comments/9"),
            ("DELETE", "/repos/o/r/issues/4/labels/bug"),
            ("PUT", "/repos/o/r/issues/4/lock"),
            ("POST", "/repos/o/r/pulls"),
            ("POST", "/repos/o/r/pulls/2/comments"),
            ("POST", "/repos/o/r/statuses/abc"),
            ("POST", "/repos/o/r/check-runs"),
            ("DELETE", "/repos/o/r/releases/assets/3"),
            ("PUT", "/repos/o/r/branches/main/protection"),
            ("PUT", "/repos/o/r/branches/rel/1/protection"),
            ("POST", "/repos/o/r/branches/main/protection/required_signatures"),
            ("PUT", "/repos/o/r/environments/prod/secrets/K"),
            ("PATCH", "/repos/o/r"),
            ("PUT", "/repos/o/r/collaborators/u"),
            ("POST", "/user/repos"),
            ("POST", "/orgs/acme/repos"),
            ("PATCH", "/user/repository_invitations/7"),
        ] {
            assert!(content_rest(m, p), "{m} {p} is a content write");
        }
        for (m, p) in [
            ("GET", "/repos/o/r/labels"),
            ("GET", "/repositories/35184372154368/labels"),
            ("GET", "/repos/o/r/issues/4"),
            ("GET", "/repos/o/r"),
            ("GET", "/repos/o/r/branches/main/protection"),
            ("PUT", "/repos/o/r/pulls/2/merge"),
            ("POST", "/repos/o/r/forks"),
            ("POST", "/repos/o/r/git/refs"),
            ("POST", "/repos/o/r/git/blobs"),
            ("POST", "/repos/o/r/actions/runs/5/cancel"),
            ("POST", "/repos/o/r/issues/4/reactions"),
            ("POST", "/repos/o/r/transfer"),
            ("POST", "/user/keys"),
            ("POST", "/repos"),
            ("GET", "/user/repos"),
            ("PATCH", "/user/repository_invitations"),
            ("POST", "/meta"),
        ] {
            assert!(!content_rest(m, p), "{m} {p} is not");
        }
        let input = |e: &str| serde_json::json!({ "event": e });
        assert!(content_graphql("createIssue", None));
        assert!(content_graphql("createRepository", None));
        assert!(content_graphql("addPullRequestReview", Some(&input("COMMENT"))));
        assert!(!content_graphql("addPullRequestReview", Some(&input("APPROVE"))));
        assert!(!content_graphql("mergePullRequest", None));
        assert!(!content_graphql("enqueuePullRequest", None));
        assert!(!content_graphql("viewer", None));
    }

    /// The content limits: 80 a minute and 500 an hour per authenticated key, none for an anonymous one, and neither
    /// listed in `/rate_limit`.
    #[test]
    fn content_limits_are_githubs_and_stay_out_of_rate_limit() {
        let u = RateKey::User(AccountId(DbId(7)));
        assert_eq!((u.limit(Resource::ContentMinute), u.limit(Resource::ContentHour)), (Some(80), Some(500)));
        assert_eq!(IP().limit(Resource::ContentMinute), None);
        let mut i = Isolate::new("a".into());
        let now = 1_800_000_000_000;
        let f = i.flush(&u, &[Resource::ContentMinute], now);
        i.answered(&u, &f, &[Total { resource: "content_minute".into(), window: f.counts[0].window, total: 79 }]);
        assert!(matches!(i.admit(&u, Resource::ContentMinute, now), Admit::Yes(_)));
        assert!(matches!(i.admit(&u, Resource::ContentMinute, now), Admit::No(_)));
        assert!(i.windows(&u, now).iter().all(|(n, _)| !n.starts_with("content")));
        assert_eq!(Resource::parse("push_bytes"), Some(Resource::PushBytes));
    }

    /// BF-86's capped account against its counter (F298): 8 isolates' clients offer ten times an account's byte cap in
    /// one window, up to 12 pushes in flight, each admitted by the counter's ledger and trued up to its real size when
    /// its body ends. Some declare their size (`Content-Length`, which is what the edge reads, or less when the edge's
    /// own cap cuts the body), some (chunked) declare none and reserve the window's rest. Whatever the order, the window
    /// holds at most the cap plus one push: a push is admitted only under the cap, and what it adds past it is its own.
    #[test]
    fn a_push_byte_window_holds_at_most_the_cap_plus_one_push_whatever_the_isolates() {
        let key = RateKey::Account(AccountId(DbId(70))).name();
        let (cap, push) = (2u64 << 20, 512u64 << 10);
        for seed in 1..=50u64 {
            let mut rng = seed;
            let mut next = move |n: u64| {
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (rng >> 33) % n
            };
            let w = window_start(&key, Resource::PushBytes, 1_800_000_000);
            let t0 = w * 1_000 + 5;
            let mut l = PushLedger::default();
            let mut flying: Vec<(String, u64)> = Vec::new();
            let (mut admitted, mut refused, mut n) = (0u64, 0u64, 0u64);
            for step in 0..400u64 {
                let now = t0 + step * 100;
                // End a push in flight now and then, with its real size.
                if !flying.is_empty() && (next(3) == 0 || flying.len() >= 12) {
                    let (id, real) = flying.swap_remove(next(flying.len() as u64) as usize);
                    l.done(&id, real);
                    admitted += real;
                }
                if step % 2 == 1 {
                    continue;
                }
                n += 1;
                let real = push / 2 + next(push);
                let want = if next(3) == 0 { None } else { Some(real) };
                // The edge's own cap cut one in five bodies short of what they declared.
                let real = if want.is_some() && next(5) == 0 { real / 3 } else { real };
                let ask = PushAsk {
                    id: format!("p{n}"),
                    isolate: format!("i{}", next(8)),
                    bytes: Some(cap),
                    want,
                    pushes: Some(12),
                    check: false,
                };
                match l.admit(&key, &ask, now) {
                    PushAnswer::Admitted { .. } => flying.push((ask.id.clone(), real)),
                    PushAnswer::Bytes { used, .. } => {
                        assert!(used >= cap, "seed {seed}: refused below the cap at {used}");
                        refused += 1;
                    }
                    PushAnswer::Pushes { .. } => refused += 1,
                }
                assert!(l.used(w) < cap + push * 3 / 2, "seed {seed}: window holds {} with reservations", l.used(w));
            }
            for (id, real) in flying.drain(..) {
                l.done(&id, real);
                admitted += real;
            }
            assert_eq!(l.used(w), admitted, "seed {seed}: the window is what was read");
            assert!(admitted < cap + push * 3 / 2, "seed {seed}: admitted {admitted} past the cap plus one push");
            assert!(admitted >= cap / 2, "seed {seed}: stopped at {admitted}");
            assert!(refused > 0, "seed {seed}: nothing refused at ten times the cap");
        }
    }

    /// A push's ask is one call: a retried ask counts nothing twice; a refused push (lease cap full) reserves nothing;
    /// a push that declared no size holds the window's rest until it ends, so a concurrent one is refused, then frees
    /// what it did not use; the check takes nothing; and the next window starts empty.
    #[test]
    fn a_push_reservation_is_taken_once_trued_up_and_held_by_no_refused_push() {
        let key = RateKey::Account(AccountId(DbId(71))).name();
        let w = window_start(&key, Resource::PushBytes, 1_800_000_000);
        let now = w * 1_000 + 5;
        let ask = |id: &str, want: Option<u64>| PushAsk {
            id: id.into(),
            isolate: "i".into(),
            bytes: Some(1000),
            want,
            pushes: Some(2),
            check: false,
        };
        let mut l = PushLedger::default();
        assert_eq!(l.admit(&key, &ask("a", Some(300)), now), PushAnswer::Admitted { reserved: 300, used: 300 });
        assert_eq!(l.admit(&key, &ask("a", Some(300)), now), PushAnswer::Admitted { reserved: 300, used: 300 });
        // b declares nothing: it reserves the rest.
        assert_eq!(l.admit(&key, &ask("b", None), now), PushAnswer::Admitted { reserved: 700, used: 1000 });
        assert!(matches!(l.admit(&key, &ask("c", Some(1)), now), PushAnswer::Bytes { used: 1000, .. }));
        let check = PushAsk { check: true, ..ask("d", None) };
        assert!(matches!(l.admit(&key, &check, now), PushAnswer::Bytes { .. }));
        l.done("b", 100);
        assert_eq!(l.used(w), 400);
        assert_eq!(l.admit(&key, &check, now), PushAnswer::Admitted { reserved: 0, used: 400 });
        assert!(!l.pushes.contains_key("d"), "a check reserves nothing");
        // Two leases: a and e; f is refused and holds no bytes.
        assert!(matches!(l.admit(&key, &ask("e", Some(10)), now), PushAnswer::Admitted { .. }));
        assert_eq!(l.admit(&key, &ask("f", Some(10)), now), PushAnswer::Pushes { held: 2 });
        assert!(!l.pushes.contains_key("f"));
        assert_eq!(l.used(w), 410);
        // A push past its declared size counts what it read; the next window starts from nothing.
        l.done("a", 900);
        assert_eq!(l.used(w), 1010);
        let later = (w + 60) * 1_000 + 5;
        assert!(matches!(l.admit(&key, &ask("g", Some(5)), later), PushAnswer::Admitted { used: 5, .. }));
        // A key with only a lease cap reserves no bytes.
        let leases = PushAsk { bytes: None, pushes: Some(3), ..ask("h", None) };
        assert!(matches!(l.admit(&key, &leases, later), PushAnswer::Admitted { reserved: 0, .. }));
    }

    #[test]
    fn a_push_lease_counts_once_per_push_and_lapses_after_its_ttl() {
        let mut l = Leases::default();
        assert_eq!(l.hold("a", 2, 0, 100), Ok(1));
        assert_eq!(l.hold("a", 2, 10, 100), Ok(1), "a retried hold renews");
        assert_eq!(l.hold("b", 2, 10, 100), Ok(2));
        assert_eq!(l.hold("c", 2, 20, 100), Err(2));
        l.release("a");
        assert_eq!(l.hold("c", 2, 30, 100), Ok(2));
        // b lapsed at 110 without a release; c holds until 130.
        assert_eq!(l.hold("d", 2, 115, 100), Ok(2));
        assert_eq!(l.hold("e", 2, 116, 100), Err(2));
        assert_eq!(l.hold("d", 2, 117, 100), Ok(2), "a retried hold renews at the cap too");
    }

    #[test]
    fn a_cap_refusal_names_the_cap_whose_it_is_and_the_pusher() {
        let h = CapHit::Bytes { scope: "account acme".into(), cap: 4 << 20, used: 5 << 20, retry_s: 0 };
        let l = h.lines("dev1").join(" ");
        assert!(l.contains("account acme") && l.contains("4.0 MiB a minute") && l.contains("Pushed by dev1"), "{l}");
        assert_eq!(h.retry_s(), 1);
        let p = CapHit::Pushes { scope: "network 7".into(), cap: 3 };
        assert!(p.reason().contains("network 7") && p.reason().contains('3'));
    }

    #[test]
    fn a_304_gives_back_its_count_and_a_new_window_starts_from_nothing() {
        let (k, now) = (IP(), 1_800_000_000_000);
        let mut i = Isolate::new("a".into());
        let f = i.flush(&k, &[Resource::Core], now);
        i.answered(&k, &f, &[Total { resource: "core".into(), window: f.counts[0].window, total: 59 }]);
        assert!(matches!(i.admit(&k, Resource::Core, now), Admit::Yes(w) if w.remaining() == 0));
        assert!(matches!(i.admit(&k, Resource::Core, now), Admit::No(_)));
        i.release(&k, Resource::Core, now);
        assert!(matches!(i.admit(&k, Resource::Core, now), Admit::Yes(_)));
        // Once a flush has carried the count, the counter holds it, so a 304 after the flush takes nothing back.
        let f2 = i.flush(&k, &[], now);
        i.release(&k, Resource::Core, now);
        assert_eq!(i.flush(&k, &[], now).counts, f2.counts);
        let next = (f.counts[0].window + 3_600) * 1_000;
        assert_eq!(i.admit(&k, Resource::Core, next), Admit::Ask);
    }
}
