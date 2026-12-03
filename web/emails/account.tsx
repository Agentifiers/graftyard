// Account email: signup verification, password reset, the new-sign-in, new-key and second-factor notices, and an org
// invitation by email. Each link carries a single-use code the `Identity` chain issued; the message states how long it
// lasts.
//
// Placeholders: `{{login}}`, `{{email}}`, `{{link}}` (the full verify, reset, or accept address), `{{expires}}` (in
// words, such as "1 hour"), `{{when}}`, `{{where}}` (the sign-in's place and client), `{{key_title}}`,
// `{{fingerprint}}`, `{{factor}}`, `{{action}}`, `{{org}}`, `{{inviter}}`, `{{role}}`, and `{{host}}`.

import type { ReactNode } from "react";
import { Column, Row, Section } from "react-email";

import { font, light, mono } from "./brand";
import { Action, B, Fallback, FooterLink, Layout, P, url } from "./layout";

const settings = <FooterLink href={url("/settings/emails")}>Email settings</FooterLink>;
const security = <FooterLink href={url("/settings/security")}>Security settings</FooterLink>;

export function Verify() {
  return (
    <Layout
      preview="Confirm {{email}} to finish creating your Graftyard account"
      eyebrow="Account · {{login}}"
      heading="Confirm your email address"
      why={
        <>
          You are receiving this because <B>{"{{email}}"}</B> was used to sign up on {"{{host}}"}.
          If that was not you, ignore this message: the account cannot be used until the address is
          confirmed.
        </>
      }
      links={settings}
    >
      <P>
        Welcome, <B>{"{{login}}"}</B>. Confirm <B>{"{{email}}"}</B> to finish creating your account.
        Until you do, the account cannot sign in, push, or comment.
      </P>
      <Action href="{{link}}">Confirm email address</Action>
      <P muted>This link works once and expires in {"{{expires}}"}.</P>
      <Fallback href="{{link}}" />
    </Layout>
  );
}

export function Reset() {
  return (
    <Layout
      preview="Reset the password for {{login}} on Graftyard"
      eyebrow="Account · {{login}}"
      heading="Reset your password"
      why={
        <>
          You are receiving this because someone asked to reset the password for{" "}
          <B>{"{{login}}"}</B>. If it was not you, ignore this message: your password stays as it
          is.
        </>
      }
      links={security}
    >
      <P>
        We received a request to reset the password for <B>{"{{login}}"}</B>. Choose a new one with
        the button below.
      </P>
      <Action href="{{link}}">Choose a new password</Action>
      <P muted>
        This link works once and expires in {"{{expires}}"}. Resetting signs you out of every other
        session.
      </P>
      <Fallback href="{{link}}" />
    </Layout>
  );
}

export function SignIn() {
  return (
    <Layout
      preview="A new sign-in to {{login}} from {{where}}"
      eyebrow="Security · {{login}}"
      heading="New sign-in to your account"
      why={<>You are receiving this because a new device or browser signed in to {"{{login}}"}.</>}
      links={security}
    >
      <P>
        Your account <B>{"{{login}}"}</B> was signed in to from a device we have not seen before.
      </P>
      <Detail
        rows={[
          ["When", "{{when}}"],
          ["Where", "{{where}}"],
        ]}
      />
      <P>
        If this was you, there is nothing to do. If not, reset your password and review your
        sessions now.
      </P>
      <Action href={url("/settings/security")}>Review sessions</Action>
    </Layout>
  );
}

export function NewKey() {
  return (
    <Layout
      preview="A new SSH key was added to {{login}}"
      eyebrow="Security · {{login}}"
      heading="A new SSH key was added"
      why={
        <>
          You are receiving this because a key was added to {"{{login}}"}. Graftyard sends this for
          every new key.
        </>
      }
      links={security}
    >
      <P>
        The key <B>{"{{key_title}}"}</B> can now push and pull as <B>{"{{login}}"}</B>.
      </P>
      <Detail
        rows={[
          [
            "Fingerprint",
            <span key="f" style={{ fontFamily: mono, fontSize: "13px", wordBreak: "break-all" }}>
              {"{{fingerprint}}"}
            </span>,
          ],
          ["Added", "{{when}}"],
        ]}
      />
      <P>If you did not add it, delete it and reset your password.</P>
      <Action href={url("/settings/keys")}>Review your keys</Action>
    </Layout>
  );
}

export function Invitation() {
  return (
    <Layout
      preview="{{inviter}} invited you to join {{org}} on Graftyard"
      eyebrow="Invitation · {{org}}"
      heading="Join {{org}} on Graftyard"
      why={
        <>
          You are receiving this because <B>{"{{inviter}}"}</B> invited <B>{"{{email}}"}</B>. The
          invitation goes to whoever confirms this address on their account; ignore this message to
          let it lapse.
        </>
      }
    >
      <P>
        <B>{"{{inviter}}"}</B> invited you to join the <B>{"{{org}}"}</B> organization as{" "}
        {"{{role}}"}.
      </P>
      <Action href="{{link}}">Accept invitation</Action>
      <P muted>
        Sign in or create an account, then confirm <B>{"{{email}}"}</B> to accept. The invitation
        expires in {"{{expires}}"}.
      </P>
      <Fallback href="{{link}}" />
    </Layout>
  );
}

// `{{action}}` is "added", "removed", or "generated"; `{{factor}}` names the factor, such as "an authenticator app",
// "a security key 'YubiKey 5C'", or "new recovery codes", and reads before the action with no verb to agree.
export function Factor() {
  return (
    <Layout
      preview="Two-factor authentication on {{login}} changed: {{factor}} {{action}}"
      eyebrow="Security · {{login}}"
      heading="Your two-factor settings changed"
      why={
        <>
          You are receiving this because the second factors on {"{{login}}"} changed. Graftyard
          sends this for every change.
        </>
      }
      links={security}
    >
      <P>
        Your account <B>{"{{login}}"}</B> has a two-factor change: <B>{"{{factor}}"}</B>{" "}
        {"{{action}}"}.
      </P>
      <Detail
        rows={[
          ["Change", "{{factor}} {{action}}"],
          ["When", "{{when}}"],
        ]}
      />
      <P>
        If this was you, there is nothing to do. If not, sign in now, review your second factors,
        and reset your password.
      </P>
      <Action href={url("/settings/security")}>Review security settings</Action>
    </Layout>
  );
}

/** A small two-column table of facts, such as a sign-in's time and place. */
function Detail(props: { rows: [string, ReactNode][] }) {
  return (
    <Section
      className="gy-line"
      style={{
        border: `1px solid ${light.line}`,
        borderRadius: "6px",
        margin: "20px 0 0",
        tableLayout: "fixed",
      }}
    >
      {props.rows.map(([k, v], i) => (
        <Row
          key={k}
          className="gy-line"
          style={{ borderTop: i ? `1px solid ${light.line}` : undefined }}
        >
          <Column
            width="120"
            className="gy-muted"
            style={{
              width: "120px",
              padding: "10px 16px",
              fontFamily: font,
              fontSize: "14px",
              color: light.muted,
              verticalAlign: "top",
            }}
          >
            {k}
          </Column>
          <Column
            className="gy-ink"
            style={{ padding: "10px 16px", fontFamily: font, fontSize: "14px", color: light.ink }}
          >
            {v}
          </Column>
        </Row>
      ))}
    </Section>
  );
}
