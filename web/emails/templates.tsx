// The template list `build.mjs` renders, by the file name the consumer includes (`crates/git/src/email.rs`), and the
// sample values its `--preview` fills in for screenshots.

import { render } from "react-email";

import { Factor, Invitation, NewKey, Reset, SignIn, Verify } from "./account";
import { Comment, Merged, Opened, Review, ReviewRequested, State } from "./notifications";

export { render };

export const templates = {
  comment: <Comment />,
  opened: <Opened />,
  "review-approved": <Review verdict="approved" />,
  "review-changes": <Review verdict="changes" />,
  "review-commented": <Review verdict="commented" />,
  "review-requested": <ReviewRequested />,
  merged: <Merged />,
  closed: <State closed />,
  reopened: <State closed={false} />,
  verify: <Verify />,
  reset: <Reset />,
  "sign-in": <SignIn />,
  "new-key": <NewKey />,
  factor: <Factor />,
  invitation: <Invitation />,
};

const thread = "https://graftyard.dev/acme/payments/pull/482";

export const samples: Record<string, Record<string, string>> = {
  common: {
    host: "graftyard.dev",
    login: "mara",
    actor: "devon",
    repo: "acme/payments",
    number: "482",
    title: "Retry ledger writes when the leader steps down",
    kind: "pull request",
    thread_url: thread,
    reason: "you are watching acme/payments",
    unsubscribe_url: "https://graftyard.dev/notifications/unsubscribe/7f3a9c",
    base: "main",
    body: "Looks good overall. One thing: the retry should keep the same request id, so a second attempt after a lost reply commits once.\n\nCan you add a test that drops the first ack?",
    email: "mara@acme.example",
    link: "https://graftyard.dev/account/verify/5k2q8w",
    expires: "24 hours",
    when: "3 December 2026, 14:07 UTC",
    where: "Firefox on macOS, near Lisbon, Portugal",
    key_title: "work laptop",
    fingerprint: "SHA256:qJ4k3F0wG9bM2pZ7cX1vN8tR5yH6uL0eA3sD2fK9jQw",
    org: "acme",
    inviter: "devon",
    role: "a member",
  },
  "review-approved": {
    body: "Approved. The request id fix and the dropped-ack test both read well.",
  },
  "review-changes": {
    body: "The retry still mints a new request id on each attempt. Please keep the first one.",
  },
  "review-requested": {},
  opened: {
    body: "Ledger writes fail with NotLeader during a step-down and the client gives up. This retries them on the new leader.",
  },
  reset: { link: "https://graftyard.dev/password/reset/9wq3za", expires: "1 hour" },
  factor: { factor: "a security key 'YubiKey 5C'", action: "added" },
  invitation: { link: "https://graftyard.dev/orgs/acme/invitation/ab12cd", expires: "7 days" },
  closed: { kind: "issue", title: "Clone over SSH hangs after the first pack", number: "317" },
  reopened: { kind: "issue", title: "Clone over SSH hangs after the first pack", number: "317" },
};
