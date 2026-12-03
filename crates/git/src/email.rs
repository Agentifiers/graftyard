//! The `Email` consumer's pure half: notification mail and reply-by-email (`build/BUILD-PLAN.md`, M7-WP9;
//! `design/DESIGN.md`, "Stack", Email Sending and Email Routing).
//!
//! - **What a notice mails.** `mails` turns one committed entry into one message per (account, thread) that
//!   `crate::inbox::notices` owes, using the same readers and reasons as the `Inbox`, so mail and web agree. The
//!   consumer then keeps only accounts whose `Identity` delivery setting asks for email and who have a verified
//!   address (`graftyard_identity::email`).
//! - **Templates.** Every message is a React Email template rendered at build time (`web/emails/`, `npm run emails`) to
//!   HTML and text with `{{name}}` placeholders, included here. `fill` escapes each value for HTML, or leaves it as is
//!   for the text part, so no React runs on the send path and a comment body can never inject markup.
//! - **Threading.** Every message of a thread carries `References` and `In-Reply-To` naming the thread's root
//!   `Message-ID` (`thread_root`), the scheme GitHub's notification mail uses. Email Sending sets each message's own
//!   `Message-ID` and refuses one set by the caller, so the root is a stable name no message carries: clients thread by
//!   `References` against it, as they thread a reply to a message they never received.
//! - **Reply-by-email.** The `Reply-To` of each message is `reply+<token>@<reply domain>`. The token names the
//!   account and thread and an HMAC-SHA256 tag under the install's reply key (`ReplyToken`), so a reply from anyone who
//!   does not hold that address, or with a token altered in any byte, posts nothing. `Inbound::parse` reads the
//!   routed message: its token, its `From`, and the reply text above the quoted notification.
//! - **Idempotence.** Each message's `X-Graftyard-Notice` names `(chain, index, account, thread)`. The consumer sends a
//!   batch, then commits its cursor (`ConsumerCursorCmd { Email }`), so a batch sent and not committed is sent again:
//!   at least once, as `Notify` is. BF-80's "none twice" rests on the consumer's per-object sent set
//!   (`workers/site/src/email.rs`), which keeps each notice key until its cursor commits.

use graftyard_identity::ThreadId;
use graftyard_identity::sealed::hmac_sha256;
use graftyard_types::{AccountId, ChainId, DbId, Index};

use crate::inbox::Reason;
use crate::issues::{IssueKind, ReviewState};

/// A rendered template: `{{name}}` placeholders in HTML and text.
#[derive(Clone, Copy, Debug)]
pub struct Template {
    pub name: &'static str,
    pub html: &'static str,
    pub text: &'static str,
}

macro_rules! templates {
    ($($id:ident = $file:literal),* $(,)?) => {
        $(pub const $id: Template = Template {
            name: $file,
            html: include_str!(concat!("../../../web/emails/out/", $file, ".html")),
            text: include_str!(concat!("../../../web/emails/out/", $file, ".txt")),
        };)*
        /// Every template, for the placeholder check.
        pub const ALL: &[Template] = &[$($id),*];
    };
}

templates! {
    COMMENT = "comment",
    OPENED = "opened",
    REVIEW_APPROVED = "review-approved",
    REVIEW_CHANGES = "review-changes",
    REVIEW_COMMENTED = "review-commented",
    REVIEW_REQUESTED = "review-requested",
    MERGED = "merged",
    CLOSED = "closed",
    REOPENED = "reopened",
    VERIFY = "verify",
    RESET = "reset",
    SIGN_IN = "sign-in",
    NEW_KEY = "new-key",
    FACTOR = "factor",
    INVITATION = "invitation",
}

fn escape_html(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
}

/// Fills `{{name}}` from `vars`. `html` escapes each value; a placeholder with no value is left out. React escaped
/// the template's own text at build time, so only the values are escaped here.
pub fn fill(t: &str, vars: &[(&str, &str)], html: bool) -> String {
    let mut out = String::with_capacity(t.len() + 256);
    let mut rest = t;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else {
            out.push_str(&rest[i..]);
            return out;
        };
        let key = &after[..j];
        if key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !key.is_empty() {
            let v = vars.iter().find(|(k, _)| *k == key).map_or("", |(_, v)| *v);
            if html { escape_html(v, &mut out) } else { out.push_str(v) }
        } else {
            out.push_str(&rest[i..i + 2 + j + 2]);
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    out
}

/// The placeholders a template names, in order of first use.
pub fn placeholders(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = t;
    while let Some(i) = rest.find("{{") {
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else { break };
        if !out.contains(&&after[..j]) {
            out.push(&after[..j]);
        }
        rest = &after[j + 2..];
    }
    out
}

// ---- the reply token ----

/// The secret the install signs reply addresses with: the Worker secret `EMAIL_REPLY_KEY`, which the site's consumer
/// and the edge's inbound handler both read from their bindings, never through the Cloudflare API.
pub struct ReplyKey(pub [u8; 32]);

impl ReplyKey {
    /// The key as the secret `EMAIL_REPLY_KEY` holds it, which the site and the edge both read: 64 hex digits.
    pub fn from_hex(s: &str) -> Option<ReplyKey> {
        let s = s.trim();
        if s.len() != 64 {
            return None;
        }
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
        }
        Some(ReplyKey(k))
    }
}

/// A reply address's claim: this account may comment on this thread by mail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyToken {
    pub account: AccountId,
    pub thread: ThreadId,
}

/// Bytes of tag the address carries: 80 bits, so a forger has one chance in 2^80 per guess [inference].
const TAG_BYTES: usize = 10;

impl ReplyToken {
    fn mac(&self, key: &ReplyKey) -> [u8; 32] {
        let msg = format!("graftyard/reply/{}/{}", self.account.0.0, self.thread.rest_id());
        hmac_sha256(&key.0, msg.as_bytes())
    }

    /// The local part after `reply+`: `<account>.<thread rest id>.<tag hex>`, all lowercase, so a mail system that
    /// folds case keeps it valid.
    pub fn encode(&self, key: &ReplyKey) -> String {
        let tag: String = self.mac(key)[..TAG_BYTES].iter().map(|b| format!("{b:02x}")).collect();
        format!("{}.{}.{}", self.account.0.0, self.thread.rest_id(), tag)
    }

    /// The token in `local` if its tag is this key's, compared in constant time.
    pub fn decode(local: &str, key: &ReplyKey) -> Option<ReplyToken> {
        let mut parts = local.split('.');
        let (a, t, tag) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || tag.len() != TAG_BYTES * 2 {
            return None;
        }
        let account = AccountId(DbId(a.parse().ok().filter(|v: &i64| *v > 0 && a == v.to_string())?));
        let rest: u64 = t.parse().ok().filter(|v: &u64| t == v.to_string())?;
        let token = ReplyToken { account, thread: ThreadId::from_rest_id(rest) };
        let want = token.mac(key);
        let mut diff = 0u8;
        for (i, w) in want[..TAG_BYTES].iter().enumerate() {
            let got = u8::from_str_radix(tag.get(2 * i..2 * i + 2)?, 16).ok()?;
            diff |= got ^ w;
        }
        (diff == 0).then_some(token)
    }
}

// ---- outbound ----

/// What one message is about: the GHES notification fields its template takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    Comment { body: Box<str> },
    Opened { body: Box<str> },
    Review { state: ReviewState, body: Box<str> },
    ReviewRequested,
    Merged { base: Box<str> },
    State { closed: bool },
}

impl What {
    pub fn template(&self) -> Template {
        match self {
            What::Comment { .. } => COMMENT,
            What::Opened { .. } => OPENED,
            What::Review { state: ReviewState::Approved, .. } => REVIEW_APPROVED,
            What::Review { state: ReviewState::ChangesRequested, .. } => REVIEW_CHANGES,
            What::Review { .. } => REVIEW_COMMENTED,
            What::ReviewRequested => REVIEW_REQUESTED,
            What::Merged { .. } => MERGED,
            What::State { closed: true } => CLOSED,
            What::State { closed: false } => REOPENED,
        }
    }

    fn body(&self) -> &str {
        match self {
            What::Comment { body } | What::Opened { body } | What::Review { body, .. } => body,
            _ => "",
        }
    }
}

/// Why the account hears of it, in the words the footer uses ("You are receiving this because ...").
pub fn reason_words(r: Reason, repo: &str) -> String {
    match r {
        Reason::Subscribed => format!("you are watching {repo}"),
        Reason::Manual => "you are subscribed to this thread".into(),
        Reason::Author => "you opened this thread".into(),
        Reason::Comment => "you commented on this thread".into(),
        Reason::Assign => "you are assigned".into(),
        Reason::Mention => "you were mentioned".into(),
        Reason::StateChange => "you are participating in this thread".into(),
        Reason::ReviewRequested => "your review was requested".into(),
    }
}

/// One notification message, before its recipient's address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mail {
    pub account: AccountId,
    pub thread: ThreadId,
    pub chain: ChainId,
    pub index: Index,
    pub reason: Reason,
    pub kind: IssueKind,
    pub title: Box<str>,
    pub actor: Option<AccountId>,
    pub what: What,
}

/// The names a message needs that the repository's fold does not hold: logins and the repository's full name.
pub struct Names<'a> {
    pub host: &'a str,
    pub reply_domain: &'a str,
    pub repo: &'a str,
    pub login: &'a str,
    pub actor: &'a str,
}

/// A message ready for Email Sending's `send()`: everything but `from` and `to`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub subject: String,
    pub html: String,
    pub text: String,
    pub reply_to: String,
    pub headers: Vec<(&'static str, String)>,
}

/// The stable name of a thread's first message, which every message of the thread references.
pub fn thread_root(thread: ThreadId, repo: &str, host: &str) -> String {
    format!("<{repo}/{}@{host}>", thread.number)
}

/// The unsubscribe link: a one-click POST target (RFC 8058) under the same reply token, so it unsubscribes this
/// account from this thread only and needs no session.
pub fn unsubscribe_url(host: &str, token: &str) -> String {
    format!("https://{host}/notifications/unsubscribe/{token}")
}

impl Mail {
    pub fn build(&self, n: &Names<'_>, key: &ReplyKey) -> Built {
        let token = ReplyToken { account: self.account, thread: self.thread }.encode(key);
        let kind = match self.kind {
            IssueKind::Issue => "issue",
            IssueKind::PullRequest => "pull",
        };
        let thread_url = format!("https://{}/{}/{kind}/{}", n.host, n.repo, self.thread.number);
        let unsubscribe = unsubscribe_url(n.host, &token);
        let base = match &self.what {
            What::Merged { base } => base.as_ref(),
            _ => "",
        };
        let number = self.thread.number.to_string();
        let reason = reason_words(self.reason, n.repo);
        let kind_words = match self.kind {
            IssueKind::Issue => "issue",
            IssueKind::PullRequest => "pull request",
        };
        let vars: [(&str, &str); 13] = [
            ("host", n.host),
            ("repo", n.repo),
            ("number", &number),
            ("title", &self.title),
            ("kind", kind_words),
            ("actor", n.actor),
            ("login", n.login),
            ("body", self.what.body()),
            ("thread_url", &thread_url),
            ("reason", &reason),
            ("unsubscribe_url", &unsubscribe),
            ("base", base),
            ("token", &token),
        ];
        let t = self.what.template();
        let root = thread_root(self.thread, n.repo, n.host);
        // GitHub's subject: "[owner/repo] Title (#N)", the same for every message of a thread so clients that thread
        // by subject agree with `References`.
        let subject = format!("[{}] {} (#{})", n.repo, one_line(&self.title), self.thread.number);
        Built {
            subject,
            html: fill(t.html, &vars, true),
            text: fill(t.text, &vars, false),
            reply_to: format!("reply+{token}@{}", n.reply_domain),
            headers: vec![
                ("In-Reply-To", root.clone()),
                ("References", root),
                ("List-Id", format!("{} <{}.{}>", n.repo, n.repo.replace('/', "."), n.host)),
                ("List-Unsubscribe", format!("<{unsubscribe}>")),
                ("List-Unsubscribe-Post", "List-Unsubscribe=One-Click".into()),
                ("Auto-Submitted", "auto-generated".into()),
                ("X-Graftyard-Reason", self.reason.as_str().into()),
                ("X-Graftyard-Notice", notice_key(self)),
            ],
        }
    }
}

/// `(chain, index, account, thread)`: what makes one message once.
pub fn notice_key(m: &Mail) -> String {
    format!("{}/{}/{}/{}", m.chain, m.index.0, m.account.0.0, m.thread.rest_id())
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The messages one entry owes, from `notices`' readers for it: one per (account, thread), with the event's own fields
/// (the comment or review text, the verdict) from the entry. `base_of` names a merge's base branch for its message.
pub fn mails(
    chain: ChainId,
    e: &graftyard_raft::LogEntry<crate::repo::RepoEvent>,
    owed: &[(AccountId, Vec<crate::inbox::Notice>)],
    base_of: &dyn Fn(&crate::refs::RefName) -> Box<str>,
) -> Vec<Mail> {
    use crate::issues::{CommentEvent, CommentTarget, IssueChange, ReviewEvent};
    use crate::repo::RepoEvent as E;
    let graftyard_raft::EntryBody::Events(evs) = &e.body else { return Vec::new() };
    let mut out = Vec::new();
    for ev in evs {
        let (n, actor, what) = match ev {
            E::IssueOpened { n, capture } => (*n, capture.author, What::Opened { body: capture.body.clone() }),
            E::PrOpened { n, capture, .. } => {
                (*n, capture.issue.author, What::Opened { body: capture.issue.body.clone() })
            }
            E::Comment(CommentEvent::Created {
                on: CommentTarget::Issue(n) | CommentTarget::Review { n, .. },
                author,
                body,
                ..
            }) => (*n, *author, What::Comment { body: body.clone() }),
            E::Review(ReviewEvent::Submitted { n, reviewer, state, body, .. }) if *state != ReviewState::Pending => {
                (*n, *reviewer, What::Review { state: *state, body: body.clone() })
            }
            E::Review(ReviewEvent::Requested { n, removed: false, actor, .. }) => (*n, *actor, What::ReviewRequested),
            E::Merged { n, base, by, .. } => (*n, Some(by.0), What::Merged { base: base_of(&base.name) }),
            E::IssueChanged { n, change: IssueChange::State { open, .. }, actor } => {
                (*n, *actor, What::State { closed: !open })
            }
            _ => continue,
        };
        for (account, ns) in owed {
            // A review request mails only the requested reviewers, as GitHub does; every other event mails each reader.
            let Some(notice) = ns.iter().find(|x| x.thread.number == n.0) else { continue };
            if matches!(what, What::ReviewRequested) && notice.reason != Reason::ReviewRequested {
                continue;
            }
            if out.iter().any(|m: &Mail| m.account == *account && m.thread == notice.thread) {
                continue;
            }
            out.push(Mail {
                account: *account,
                thread: notice.thread,
                chain,
                index: e.index,
                reason: notice.reason,
                kind: notice.kind,
                title: notice.title.clone(),
                actor,
                what: what.clone(),
            });
        }
    }
    out
}

// ---- inbound ----

/// A reply as Email Routing hands it to the `email()` handler: the envelope recipient and the raw message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inbound {
    pub token: ReplyToken,
    /// The `From` address, lowercased: it must be one of the token's account's verified addresses.
    pub from: String,
    /// The reply text above the quoted notification, trimmed.
    pub body: String,
    /// The message's own `Message-ID`, which the handler's request id derives from, so a redelivered reply posts once.
    pub message_id: Option<String>,
}

/// Why an inbound message posts nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// The recipient is not `reply+<token>@`, or the token's tag is not this install's.
    BadToken,
    /// No parseable `From`, or Email Routing's DMARC result is not a pass.
    Unauthenticated,
    /// Nothing above the quote.
    Empty,
    /// An auto-reply or a bounce (`Auto-Submitted`, a null return path).
    Automatic,
    /// The `From` passed DMARC for its own domain but is not one of the token's account's verified addresses: a
    /// forwarded notice, whose address names the account, sent on by someone else.
    Unverified,
}

/// The largest reply body that becomes a comment; GitHub caps a comment at 65,536 characters.
pub const MAX_REPLY: usize = 65_536;

impl Inbound {
    /// Reads `to` (the envelope recipient) and `raw` (the RFC 5322 message). The authentication check reads only the
    /// first `Authentication-Results` field and only if Cloudflare's MX (`mx.cloudflare.net`) wrote it: Email Routing
    /// "prepends a standard Authentication-Results header", so a Worker should "read the first Authentication-Results
    /// header ... and verify that its authentication service identifier is mx.cloudflare.net. Other
    /// Authentication-Results headers may have been supplied by the sender and should not be trusted" [doc,
    /// https://developers.cloudflare.com/email-routing/email-workers/, "Authentication results"]. A message with no
    /// such field (workerd issue 6740 reports one on mail forwarded through Gmail) posts nothing. BF-81's hosted row
    /// sends a forged `mx.cloudflare.net; dmarc=pass` field from a failing domain to check the prepend.
    ///
    /// A message that passes still needs `author`: the token says which account and thread, not who may use it.
    pub fn parse(to: &str, raw: &[u8], key: &ReplyKey) -> Result<Inbound, Drop> {
        let local = to.trim().to_ascii_lowercase();
        let local = local.split('@').next().unwrap_or_default();
        let token = local.strip_prefix("reply+").and_then(|t| ReplyToken::decode(t, key)).ok_or(Drop::BadToken)?;
        let msg = mail_parser::MessageParser::default().parse(raw).ok_or(Drop::Unauthenticated)?;
        if msg.header_raw("Auto-Submitted").is_some_and(|v| !v.trim().eq_ignore_ascii_case("no"))
            || msg.return_path().as_text().is_some_and(|r| r.trim().trim_matches(['<', '>']).is_empty())
        {
            return Err(Drop::Automatic);
        }
        let first_ar = msg.headers().iter().find(|h| h.name.as_str().eq_ignore_ascii_case("Authentication-Results"));
        let ar = first_ar.and_then(|h| raw.get(h.offset_start as usize..h.offset_end as usize));
        let ar = ar.map(|b| String::from_utf8_lossy(b).to_ascii_lowercase()).unwrap_or_default();
        // A result is its method and value, then properties: Cloudflare writes `dmarc=pass header.from=<domain>
        // policy.dmarc=reject` (graft-m7e, `tests/m7/raw/bf80/forged-header-probe.txt`).
        let ar_ok = ar.trim_start().starts_with("mx.cloudflare.net")
            && ar.split(';').any(|p| p.split_whitespace().next() == Some("dmarc=pass"));
        if !ar_ok {
            return Err(Drop::Unauthenticated);
        }
        let from = msg
            .from()
            .and_then(|f| f.first())
            .and_then(|a| a.address())
            .map(|a| a.trim().to_ascii_lowercase())
            .ok_or(Drop::Unauthenticated)?;
        let text = msg.body_text(0).map(|t| t.into_owned()).unwrap_or_default();
        let body = reply_text(&text);
        if body.is_empty() {
            return Err(Drop::Empty);
        }
        let message_id = msg.message_id().map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        Ok(Inbound { token, from, body: body.chars().take(MAX_REPLY).collect(), message_id })
    }

    /// The account the reply posts as: the token's, and only when `From` is one of that account's verified addresses
    /// (`graftyard_identity::email::EmailRows::verified`, read from its `Identity` fold), as GHES checks the sender of
    /// a reply too. The token alone is a capability anyone holding a forwarded notice has.
    pub fn author<'a>(&self, mut verified: impl Iterator<Item = &'a str>) -> Result<AccountId, Drop> {
        if verified.any(|a| a.eq_ignore_ascii_case(&self.from)) {
            Ok(self.token.account)
        } else {
            Err(Drop::Unverified)
        }
    }
}

/// An account message (verify, reset, the sign-in and new-key notices, an invitation) ready for `send()`: the
/// template filled with `vars`, no `Reply-To`, and `Auto-Submitted`, so an out-of-office reply never answers it. The
/// edge sends these itself (`workers/edge/src/mail.rs`), and M7-WP10's notices go through the same call.
pub fn account_mail(t: Template, subject: &str, vars: &[(&str, &str)]) -> Built {
    Built {
        subject: one_line(subject),
        html: fill(t.html, vars, true),
        text: fill(t.text, vars, false),
        reply_to: String::new(),
        headers: vec![("Auto-Submitted", "auto-generated".into()), ("X-Graftyard-Notice", t.name.into())],
    }
}

/// What a failed `send()` means for its message, by the error's `code` (Email Sending's error table, [doc,
/// https://developers.cloudflare.com/email-service/api/send-emails/workers-api/, "Error codes"]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendFailure {
    /// The service or the install's sending setup: the consumer keeps its cursor and tries the batch again later, so
    /// an outage delays mail and loses none (BF-80's block).
    Hold,
    /// This message or this recipient: it is logged and skipped, so one bad address never holds everyone's mail.
    Skip,
}

pub fn send_failure(code: Option<&str>) -> SendFailure {
    match code {
        Some(
            "E_RECIPIENT_SUPPRESSED"
            | "E_RECIPIENT_NOT_ALLOWED"
            | "E_RECIPIENT_PLAN_RESTRICTED"
            | "E_VALIDATION_ERROR"
            | "E_CONTENT_TOO_LARGE"
            | "E_DELIVERY_FAILED",
        ) => SendFailure::Skip,
        Some(c) if c.starts_with("E_HEADER") => SendFailure::Skip,
        _ => SendFailure::Hold,
    }
}

/// One message through a `send_email` binding (`env.send_email("EMAIL")`), from `from` to `to`. The error's `code`
/// says whether it is this message's (`send_failure`).
#[cfg(feature = "worker")]
pub async fn send(binding: &worker::SendEmail, from: &str, to: &str, b: &Built) -> Result<(), (SendFailure, String)> {
    use wasm_bindgen::JsCast as _;
    let headers = js_sys::Object::new();
    for (k, v) in &b.headers {
        let _ = js_sys::Reflect::set(&headers, &(*k).into(), &v.as_str().into());
    }
    let mut msg = worker::SendEmailBuilder::builder(from, to, &b.subject).text(&b.text).html(&b.html);
    if !b.reply_to.is_empty() {
        msg = msg.reply_to(&b.reply_to);
    }
    let msg = msg.headers(headers.unchecked_ref()).build();
    match binding.send_with_builder(&msg).await {
        Ok(_) => Ok(()),
        Err(e) => {
            let code = js_sys::Reflect::get(&e, &"code".into()).ok().and_then(|c| c.as_string());
            let why = format!("{} {}", code.as_deref().unwrap_or("-"), String::from(e.message()));
            Err((send_failure(code.as_deref()), why))
        }
    }
}

/// The new text of a reply: the lines before the first quote marker, which is a `>` line, an "On ... wrote:" line,
/// or a line of dashes or underscores that starts a forwarded or quoted original, as GitHub's reply parser stops.
pub fn reply_text(text: &str) -> String {
    let mut keep = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        let wrote = t.starts_with("On ") && t.ends_with("wrote:");
        let rule = t.len() >= 5 && (t.bytes().all(|b| b == b'-') || t.bytes().all(|b| b == b'_'));
        // `-- ` (with its space) starts a signature (RFC 3676); `t` is trimmed, so the raw line is compared.
        let sig = line.trim_end_matches('\r') == "-- ";
        if t.starts_with('>') || wrote || rule || sig || t.starts_with("-----Original Message-----") {
            break;
        }
        keep.push(line.trim_end());
    }
    keep.join("\n").trim().to_owned()
}
