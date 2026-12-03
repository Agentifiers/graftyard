// Notification email: one message per notice the `Email` consumer owes a watcher who asked for email. The fields are
// GHES 3.22's notification fields (`subject.title`, `subject.type`, `reason`, `repository.full_name`, the latest
// comment), so a change of wording here changes no data. Each message of a thread shares its subject, and the consumer
// threads them with `Message-ID`, `In-Reply-To`, and `References`, as GitHub's notification mail is threaded.
//
// Placeholders: `{{actor}}` (the login that acted), `{{repo}}` (`owner/name`), `{{number}}`, `{{title}}`, `{{kind}}`
// (`issue` or `pull request`), `{{body}}` (the comment or review text), `{{thread_url}}`, `{{reason}}` (why this
// account hears of it, in words), `{{unsubscribe_url}}`, plus `{{base}}` for a merge and `{{host}}` everywhere.

import { Action, A, B, Chip, FooterLink, Layout, P, Quote, url } from "./layout";

const thread = "{{thread_url}}";

function Footer() {
  return (
    <>
      Reply to this email to comment as <B>{"{{login}}"}</B>, or{" "}
      <A href={thread}>view it on Graftyard</A>. You are receiving this because {"{{reason}}"}.
    </>
  );
}

function Links() {
  return (
    <>
      <FooterLink href="{{unsubscribe_url}}">Unsubscribe from this thread</FooterLink>
      {"  ·  "}
      <FooterLink href={url("/settings/notifications")}>Notification settings</FooterLink>
    </>
  );
}

const eyebrow = "{{repo}} · #{{number}}";

export function Comment() {
  return (
    <Layout
      preview="{{actor}} commented on {{title}}"
      eyebrow={eyebrow}
      heading="{{title}}"
      why={<Footer />}
      links={<Links />}
    >
      <P>
        <B>{"{{actor}}"}</B> commented on this {"{{kind}}"}.
      </P>
      <Quote>{"{{body}}"}</Quote>
      <Action href={thread}>View the comment</Action>
    </Layout>
  );
}

export type Verdict = "approved" | "changes" | "commented";

const verdicts: Record<Verdict, { chip: string; line: string; warn: boolean }> = {
  approved: { chip: "Approved", line: "approved these changes", warn: false },
  changes: { chip: "Changes requested", line: "requested changes", warn: true },
  commented: { chip: "Reviewed", line: "reviewed this pull request", warn: false },
};

export function Review(props: { verdict: Verdict }) {
  const v = verdicts[props.verdict];
  return (
    <Layout
      preview={`{{actor}} ${v.line} on {{title}}`}
      eyebrow={eyebrow}
      heading="{{title}}"
      why={<Footer />}
      links={<Links />}
    >
      <P>
        <Chip warn={v.warn}>{v.chip}</Chip>
      </P>
      <P>
        <B>{"{{actor}}"}</B> {v.line}.
      </P>
      <Quote>{"{{body}}"}</Quote>
      <Action href={`${thread}/files`}>View the review</Action>
    </Layout>
  );
}

export function Merged() {
  return (
    <Layout
      preview="{{actor}} merged #{{number}} into {{base}}"
      eyebrow={eyebrow}
      heading="{{title}}"
      why={<Footer />}
      links={<Links />}
    >
      <P>
        <Chip>Merged</Chip>
      </P>
      <P>
        <B>{"{{actor}}"}</B> merged this pull request into <B>{"{{base}}"}</B>.
      </P>
      <Action href={thread}>View the pull request</Action>
    </Layout>
  );
}

export function Opened() {
  return (
    <Layout
      preview="{{actor}} opened {{title}}"
      eyebrow={eyebrow}
      heading="{{title}}"
      why={<Footer />}
      links={<Links />}
    >
      <P>
        <B>{"{{actor}}"}</B> opened this {"{{kind}}"}.
      </P>
      <Quote>{"{{body}}"}</Quote>
      <Action href={thread}>View it on Graftyard</Action>
    </Layout>
  );
}

export function State(props: { closed: boolean }) {
  const did = props.closed ? "closed" : "reopened";
  return (
    <Layout
      preview={`{{actor}} ${did} {{title}}`}
      eyebrow={eyebrow}
      heading="{{title}}"
      why={<Footer />}
      links={<Links />}
    >
      <P>
        <Chip warn={props.closed}>{props.closed ? "Closed" : "Reopened"}</Chip>
      </P>
      <P>
        <B>{"{{actor}}"}</B> {did} this {"{{kind}}"}.
      </P>
      <Action href={thread}>View it on Graftyard</Action>
    </Layout>
  );
}

export function ReviewRequested() {
  return (
    <Layout
      preview="{{actor}} asked for your review on {{title}}"
      eyebrow={eyebrow}
      heading="{{title}}"
      why={<Footer />}
      links={<Links />}
    >
      <P>
        <B>{"{{actor}}"}</B> asked for your review on this pull request.
      </P>
      <Action href={`${thread}/files`}>Review the changes</Action>
    </Layout>
  );
}
