//! M7-WP9's pure half (`graftyard_git::email`): the reply address a forger cannot make, a comment body that cannot
//! inject markup, one thread per issue in every message's headers, and the routed reply that posts only when Cloudflare's
//! MX vouched for its sender. BF-80 runs the same on a test install.

use graftyard_git::email::{
    self, ALL, Built, Drop, Inbound, Mail, Names, ReplyKey, ReplyToken, What, fill, placeholders, reply_text,
};
use graftyard_git::inbox::Reason;
use graftyard_git::issues::{IssueKind, ReviewState};
use graftyard_identity::ThreadId;
use graftyard_types::{AccountId, ChainId, DbId, Index, RepoId};

const KEY: ReplyKey = ReplyKey([7; 32]);

fn thread(n: u32) -> ThreadId {
    ThreadId { repo: RepoId(DbId(4_100)), number: n }
}

fn mail(n: u32, what: What) -> Mail {
    Mail {
        account: AccountId(DbId(77)),
        thread: thread(n),
        chain: ChainId::Repo(RepoId(DbId(4_100))),
        index: Index(19),
        reason: Reason::Subscribed,
        kind: IssueKind::PullRequest,
        title: "Retry <b>ledger</b> writes".into(),
        actor: Some(AccountId(DbId(5))),
        what,
    }
}

const NAMES: Names<'static> = Names {
    host: "git.example",
    reply_domain: "reply.git.example",
    repo: "acme/payments",
    login: "mara",
    actor: "devon",
};

fn built(n: u32, what: What) -> Built {
    mail(n, what).build(&NAMES, &KEY)
}

fn header<'a>(b: &'a Built, name: &str) -> &'a str {
    &b.headers.iter().find(|(k, _)| *k == name).unwrap_or_else(|| panic!("no {name}")).1
}

#[test]
fn a_reply_token_round_trips_and_any_changed_byte_or_other_key_is_refused() {
    let t = ReplyToken { account: AccountId(DbId(77)), thread: thread(482) };
    let s = t.encode(&KEY);
    assert_eq!(ReplyToken::decode(&s, &KEY), Some(t));
    // Another install's key, and the same token for another account or thread with this tag, are refused.
    assert_eq!(ReplyToken::decode(&s, &ReplyKey([8; 32])), None);
    let (_, tag) = s.rsplit_once('.').unwrap();
    let other = ReplyToken { account: AccountId(DbId(78)), thread: thread(482) }.encode(&KEY);
    let swapped = format!("{}.{tag}", other.rsplit_once('.').unwrap().0);
    assert_eq!(ReplyToken::decode(&swapped, &KEY), None, "a tag moved onto another account");
    // Every single-character change of the tag fails.
    let base = s.len() - tag.len();
    for i in base..s.len() {
        let mut b = s.clone().into_bytes();
        b[i] = if b[i] == b'0' { b'1' } else { b'0' };
        assert_eq!(ReplyToken::decode(std::str::from_utf8(&b).unwrap(), &KEY), None, "byte {i} changed");
    }
    // The secret holds 64 hex digits; anything else is no key, so email stays off rather than signing with a short one.
    let hex: String = (0..32).map(|i| format!("{:02x}", i * 7)).collect();
    assert_eq!(ReplyKey::from_hex(&hex).unwrap().0[1], 7);
    assert!(ReplyKey::from_hex(&hex[..62]).is_none() && ReplyKey::from_hex(&format!("{}zz", &hex[..62])).is_none());
    // A number with a leading zero or sign names the same account to `parse` and must not pass as another string.
    assert_eq!(ReplyToken::decode(&format!("0{s}"), &KEY), None);
    assert_eq!(ReplyToken::decode(&format!("+{s}"), &KEY), None);
}

#[test]
fn a_comment_body_is_escaped_in_html_and_verbatim_in_text() {
    let body = "<script>alert(1)</script> & \"quoted\" {{login}}";
    let b = built(482, What::Comment { body: body.into() });
    assert!(b.html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &quot;quoted&quot;"));
    assert!(!b.html.contains("<script>"), "markup from a body reached the HTML");
    // A placeholder inside a value is the value's text, never filled again.
    assert!(b.html.contains("{{login}}") && b.text.contains("{{login}}"));
    assert!(b.text.contains(body), "the text part carries the body as written");
    // The title is escaped too, and the subject is GitHub's.
    assert!(b.html.contains("Retry &lt;b&gt;ledger&lt;/b&gt; writes"));
    assert_eq!(b.subject, "[acme/payments] Retry <b>ledger</b> writes (#482)");
}

#[test]
fn every_message_of_a_thread_shares_one_root_and_another_thread_does_not() {
    let comment = built(482, What::Comment { body: "a".into() });
    let review = built(482, What::Review { state: ReviewState::Approved, body: "b".into() });
    let merged = built(482, What::Merged { base: "main".into() });
    let other = built(483, What::Comment { body: "a".into() });
    let root = header(&comment, "References");
    assert_eq!(root, "<acme/payments/482@git.example>");
    for b in [&comment, &review, &merged] {
        assert_eq!((header(b, "References"), header(b, "In-Reply-To")), (root, root));
        assert_eq!(b.subject, comment.subject, "one subject per thread");
    }
    assert_ne!(header(&other, "References"), root);
    // `List-Unsubscribe` is the one-click HTTPS form Email Sending accepts, and the reply address names this thread.
    let unsub = header(&comment, "List-Unsubscribe");
    assert!(unsub.starts_with("<https://git.example/notifications/unsubscribe/") && unsub.ends_with('>'));
    assert_eq!(header(&comment, "List-Unsubscribe-Post"), "List-Unsubscribe=One-Click");
    let local = comment.reply_to.strip_prefix("reply+").unwrap().split('@').next().unwrap();
    assert_eq!(ReplyToken::decode(local, &KEY).map(|t| t.thread), Some(thread(482)));
    // Email Sending refuses a `Message-ID` from the caller.
    assert!(comment.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("Message-ID")));
}

#[test]
fn each_event_picks_its_template_and_every_link_in_html_is_in_text() {
    let cases = [
        (What::Comment { body: "x".into() }, "comment"),
        (What::Opened { body: "x".into() }, "opened"),
        (What::Review { state: ReviewState::Approved, body: "x".into() }, "review-approved"),
        (What::Review { state: ReviewState::ChangesRequested, body: "x".into() }, "review-changes"),
        (What::Review { state: ReviewState::Commented, body: "x".into() }, "review-commented"),
        (What::ReviewRequested, "review-requested"),
        (What::Merged { base: "main".into() }, "merged"),
        (What::State { closed: true }, "closed"),
        (What::State { closed: false }, "reopened"),
    ];
    for (what, name) in cases {
        assert_eq!(what.template().name, name);
        let b = built(482, what);
        assert!(!b.html.contains("{{") && !b.text.contains("{{"), "{name}: a placeholder left unfilled");
        for href in b.html.split("href=\"").skip(1).map(|r| r.split('"').next().unwrap()) {
            let href = href.replace("&amp;", "&");
            assert!(b.text.contains(&href), "{name}: {href} is in the HTML part but not the text part");
        }
    }
}

/// The templates `npm run emails` wrote name only placeholders the consumer or the account sender fills.
#[test]
fn every_template_names_only_known_placeholders() {
    let known = [
        "host",
        "repo",
        "number",
        "title",
        "kind",
        "actor",
        "login",
        "body",
        "thread_url",
        "reason",
        "unsubscribe_url",
        "base",
        "email",
        "link",
        "expires",
        "when",
        "where",
        "key_title",
        "fingerprint",
        "factor",
        "action",
        "org",
        "inviter",
        "role",
    ];
    assert_eq!(ALL.len(), 15);
    for t in ALL {
        for p in placeholders(t.html).into_iter().chain(placeholders(t.text)) {
            assert!(known.contains(&p), "{}: unknown placeholder {{{{{p}}}}}", t.name);
        }
        assert!(t.html.contains("prefers-color-scheme: dark"), "{}: no dark variant", t.name);
    }
}

#[test]
fn fill_leaves_a_stray_brace_alone() {
    assert_eq!(fill("a {{ b }} {{x}} {{", &[("x", "1")], true), "a {{ b }} 1 {{");
}

#[test]
fn reply_text_stops_at_the_quoted_notification() {
    let t = "Sounds good, will fix.\n\nThanks\n\nOn Thu, Dec 3, 2026 at 14:07, devon <reply+1.2.ab@x> wrote:\n> quoted";
    assert_eq!(reply_text(t), "Sounds good, will fix.\n\nThanks");
    assert_eq!(reply_text("ok\n> quoted\nmore"), "ok");
    assert_eq!(reply_text("ok\n-- \nsig"), "ok");
    assert_eq!(reply_text("> only a quote"), "");
}

fn raw(ar: &str, from: &str, extra: &str, body: &str) -> Vec<u8> {
    format!(
        "{ar}From: Mara <{from}>\r\nTo: reply@x\r\nSubject: Re: [acme/payments] t (#482)\r\nMessage-ID: <m1@mail.example>\r\n\
         {extra}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

/// Cloudflare's own field, as graft-m7e's routed replies carried it: each result has properties after its value.
const PASS: &str = "Authentication-Results: mx.cloudflare.net; dkim=pass header.d=mail.example header.s=s1 \
     header.b=AbCd; dmarc=pass header.from=mail.example policy.dmarc=reject; spf=pass smtp.mailfrom=mail.example\r\n";

#[test]
fn a_routed_reply_posts_only_with_a_valid_token_and_cloudflare_s_dmarc_pass() {
    let token = ReplyToken { account: AccountId(DbId(77)), thread: thread(482) }.encode(&KEY);
    let to = format!("reply+{token}@reply.git.example");
    let ok = Inbound::parse(&to, &raw(PASS, "MARA@mail.example", "", "LGTM\n\n> quoted"), &KEY).unwrap();
    assert_eq!((ok.from.as_str(), ok.body.as_str()), ("mara@mail.example", "LGTM"));
    assert_eq!(ok.token.thread, thread(482));
    // The handler's request id derives from it, so a redelivered reply commits once.
    assert_eq!(ok.message_id.as_deref(), Some("m1@mail.example"));
    // A forged token: the right shape with another tag.
    let forged = format!("reply+{}0000000000000000000a@reply.git.example", &token[..token.len() - 20]);
    assert_eq!(Inbound::parse(&forged, &raw(PASS, "mara@mail.example", "", "x"), &KEY), Err(Drop::BadToken));
    // DMARC failed, or the first Authentication-Results is not Cloudflare's: a pass the sender wrote below it counts
    // for nothing.
    let fail = PASS.replace("dmarc=pass", "dmarc=fail");
    assert_eq!(Inbound::parse(&to, &raw(&fail, "mara@mail.example", "", "x"), &KEY), Err(Drop::Unauthenticated));
    let spoof = format!("Authentication-Results: evil.example; dmarc=fail\r\n{PASS}");
    assert_eq!(Inbound::parse(&to, &raw(&spoof, "mara@mail.example", "", "x"), &KEY), Err(Drop::Unauthenticated));
    assert_eq!(Inbound::parse(&to, &raw("", "mara@mail.example", "", "x"), &KEY), Err(Drop::Unauthenticated));
    // A pass from any server but Cloudflare's MX is the sender's own claim.
    let theirs = PASS.replace("mx.cloudflare.net", "mx.mail.example");
    assert_eq!(Inbound::parse(&to, &raw(&theirs, "mara@mail.example", "", "x"), &KEY), Err(Drop::Unauthenticated));
    // An auto-reply and an empty reply post nothing.
    let auto = "Auto-Submitted: auto-replied\r\n";
    assert_eq!(Inbound::parse(&to, &raw(PASS, "mara@mail.example", auto, "Out of office"), &KEY), Err(Drop::Automatic));
    assert_eq!(Inbound::parse(&to, &raw(PASS, "mara@mail.example", "", "> quoted"), &KEY), Err(Drop::Empty));
}

/// A forwarded notice: a stranger holds mara's reply address and sends from their own domain, which passes DMARC for
/// that domain. The token checks and Cloudflare vouches for the sender, but the sender is not mara, so nothing posts.
#[test]
fn a_reply_posts_only_as_the_token_s_account_and_only_from_one_of_its_verified_addresses() {
    let mara = AccountId(DbId(77));
    let token = ReplyToken { account: mara, thread: thread(482) }.encode(&KEY);
    let to = format!("reply+{token}@reply.git.example");
    let stranger = PASS.replace("smtp.mailfrom=mail.example", "smtp.mailfrom=elsewhere.example");
    let r = Inbound::parse(&to, &raw(&stranger, "eve@elsewhere.example", "", "posted as mara?"), &KEY).unwrap();
    let verified = ["mara@mail.example", "m@work.example"];
    assert_eq!(r.author(verified.iter().copied()), Err(Drop::Unverified));
    // An address mara added but never verified counts for nothing either: the caller passes only verified ones.
    assert_eq!(r.author(std::iter::empty()), Err(Drop::Unverified));
    // Mara from her second verified address, in any case, posts as mara.
    let r = Inbound::parse(&to, &raw(PASS, "M@Work.Example", "", "LGTM"), &KEY).unwrap();
    assert_eq!(r.author(verified.iter().copied()), Ok(mara));
}

#[test]
fn an_account_message_fills_escaped_and_takes_no_reply() {
    let link = "https://git.example/login/verify/77.abc";
    let b = email::account_mail(
        email::VERIFY,
        "Confirm\n your <email>",
        &[("login", "<mara>"), ("email", "mara@mail.example"), ("link", link), ("expires", "24 hours")],
    );
    assert_eq!(b.subject, "Confirm your <email>", "a subject is one line");
    assert!(b.html.contains("&lt;mara&gt;") && !b.html.contains("<mara>"));
    assert!(b.text.contains("<mara>") && b.text.contains(link));
    assert!(b.reply_to.is_empty() && b.headers.contains(&("Auto-Submitted", "auto-generated".into())));
}

#[test]
fn a_send_failure_holds_the_cursor_unless_only_its_message_is_bad() {
    use email::{SendFailure, send_failure};
    for c in ["E_RATE_LIMIT_EXCEEDED", "E_DAILY_LIMIT_EXCEEDED", "E_INTERNAL_SERVER_ERROR", "E_SENDER_NOT_VERIFIED"] {
        assert_eq!(send_failure(Some(c)), SendFailure::Hold, "{c}");
    }
    assert_eq!(send_failure(None), SendFailure::Hold, "an error with no code is the binding's: hold");
    for c in ["E_RECIPIENT_SUPPRESSED", "E_VALIDATION_ERROR", "E_HEADER_NOT_ALLOWED"] {
        assert_eq!(send_failure(Some(c)), SendFailure::Skip, "{c}");
    }
}

#[test]
fn mails_follow_the_notices_and_a_review_request_mails_only_reviewers() {
    use graftyard_git::inbox::Notice;
    use graftyard_git::issues::{CommentEvent, CommentId, CommentTarget, IssueNumber, ReviewEvent};
    use graftyard_git::repo::RepoEvent;
    use graftyard_raft::{EntryBody, LogEntry, PREV_ZERO, Term};
    let chain = ChainId::Repo(RepoId(DbId(4_100)));
    let notice = |reason| Notice {
        thread: thread(482),
        reason,
        at: graftyard_types::Timestamp(1),
        index: Index(19),
        title: "t".into(),
        kind: IssueKind::PullRequest,
        latest_comment: None,
    };
    let (watcher, reviewer) = (AccountId(DbId(77)), AccountId(DbId(78)));
    let owed = vec![(watcher, vec![notice(Reason::Subscribed)]), (reviewer, vec![notice(Reason::ReviewRequested)])];
    let entry = |ev| LogEntry {
        term: Term(1),
        index: Index(19),
        prev: PREV_ZERO,
        format: graftyard_git::watch::REPO_FORMAT_EMAIL,
        tiers: graftyard_raft::TierSet::CORE,
        at: graftyard_types::Timestamp(1),
        requests: Default::default(),
        extend: None,
        body: EntryBody::Events(vec![ev]),
    };
    let comment = RepoEvent::Comment(CommentEvent::Created {
        id: CommentId(DbId(9)),
        on: CommentTarget::Issue(IssueNumber(482)),
        author: Some(AccountId(DbId(5))),
        body: "hi".into(),
        reply_to: None,
    });
    let base = |_: &graftyard_git::refs::RefName| -> Box<str> { "main".into() };
    let ms = email::mails(chain, &entry(comment), &owed, &base);
    assert_eq!(ms.iter().map(|m| m.account).collect::<Vec<_>>(), vec![watcher, reviewer]);
    let requested = RepoEvent::Review(ReviewEvent::Requested {
        n: IssueNumber(482),
        reviewers: Default::default(),
        removed: false,
        actor: Some(AccountId(DbId(5))),
    });
    let ms = email::mails(chain, &entry(requested), &owed, &base);
    assert_eq!(ms.iter().map(|m| m.account).collect::<Vec<_>>(), vec![reviewer]);
    assert_eq!(email::notice_key(&ms[0]), format!("{chain}/19/78/{}", thread(482).rest_id()));
}
