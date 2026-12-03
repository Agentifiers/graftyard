// The frame every message shares: the logo band, the card, the footer. Light is inline (every client keeps inline
// styles); dark is a class override under `prefers-color-scheme: dark` (Apple Mail, iOS Mail, Outlook for Mac) and
// `[data-ogsc]` (Outlook.com). Gmail and Outlook for Windows ignore both and invert or keep the light colours, so the
// light palette is chosen to survive an inversion: dark ink on paper, with the logo on its own dark band.
//
// Placeholders are `{{name}}` strings, which React escapes as text and leaves in attributes as written. The consumer
// fills them in at send time (`crates/git/src/email.rs`), escaping each value for HTML, so no React runs on the send path.

import {
  Body,
  Button,
  Container,
  Head,
  Hr,
  Html,
  Img,
  Link,
  Preview,
  Section,
  Text,
} from "react-email";
import type { CSSProperties, ReactNode } from "react";

import { band, dark, font, geistLatin, light, logoPath, mono } from "./brand";

/** Every link and image is absolute on the install's own host. */
export const url = (path: string) => `https://{{host}}${path}`;

const css = `
:root { color-scheme: light dark; supported-color-schemes: light dark; }
@font-face { font-family: Geist; font-style: normal; font-weight: 400 600; font-display: swap;
  src: url(${geistLatin}) format("woff2"); }
a { text-decoration-thickness: 1px; text-underline-offset: 3px; }
@media (max-width: 620px) {
  .gy-pad { padding-left: 24px !important; padding-right: 24px !important; }
  .gy-h1 { font-size: 22px !important; line-height: 28px !important; }
}
${scheme("@media (prefers-color-scheme: dark) {", "}", "")}
${scheme("", "", "[data-ogsc] ")}
`;

/** The dark overrides, once under the media query and once for Outlook.com's `[data-ogsc]` wrapper. */
function scheme(open: string, close: string, prefix: string): string {
  const rule = (cls: string, decl: string) => `${prefix}.${cls} { ${decl} }`;
  return [
    open,
    rule("gy-page", `background-color: ${dark.page} !important;`),
    // Body paints its colour on the body and on its own wrapping cell, whose class is the body's.
    `${prefix}.gy-page > table > tbody > tr > td { background-color: ${dark.page} !important; }`,
    rule(
      "gy-card",
      `background-color: ${dark.card} !important; border-color: ${dark.line} !important;`,
    ),
    rule("gy-band", `border-bottom: 1px solid ${dark.line} !important;`),
    rule("gy-ink", `color: ${dark.ink} !important;`),
    rule("gy-muted", `color: ${dark.muted} !important;`),
    rule("gy-accent", `color: ${dark.accent} !important;`),
    rule("gy-line", `border-color: ${dark.line} !important;`),
    rule(
      "gy-quote",
      `background-color: ${dark.quote} !important; border-color: ${dark.accent} !important;`,
    ),
    rule("gy-code", `background-color: ${dark.quote} !important; color: ${dark.ink} !important;`),
    rule(
      "gy-btn",
      `background-color: ${dark.action} !important; color: ${dark.actionInk} !important;`,
    ),
    rule("gy-chip", `background-color: ${dark.okBg} !important; color: ${dark.accent} !important;`),
    rule("gy-warn", `background-color: ${dark.warnBg} !important; color: ${dark.warn} !important;`),
    close,
  ].join("\n");
}

const text: CSSProperties = {
  fontFamily: font,
  fontSize: "15px",
  lineHeight: "24px",
  color: light.ink,
  margin: 0,
};

export function Layout(props: {
  preview: string;
  /** The small line over the heading: the repository and thread, or the account. */
  eyebrow: string;
  heading: string;
  children: ReactNode;
  /** The footer's first line: why this message came. */
  why: ReactNode;
  /** The footer's links, such as unsubscribe and settings. */
  links?: ReactNode;
}) {
  return (
    <Html lang="en">
      <Head>
        <meta name="color-scheme" content="light dark" />
        <meta name="supported-color-schemes" content="light dark" />
        <style>{css}</style>
      </Head>
      <Preview>{props.preview}</Preview>
      <Body
        className="gy-page"
        style={{ backgroundColor: light.page, margin: 0, padding: "32px 12px" }}
      >
        <Container
          className="gy-card"
          style={{
            width: "100%",
            maxWidth: "600px",
            backgroundColor: light.card,
            border: `1px solid ${light.line}`,
            borderRadius: "8px",
            overflow: "hidden",
          }}
        >
          <Section
            className="gy-band gy-pad"
            style={{ backgroundColor: band, padding: "26px 40px" }}
          >
            <Link href={url("/")} data-skip-in-text="true">
              <Img
                src={url(logoPath)}
                width="141"
                height="30"
                alt="Graftyard"
                style={{ display: "block" }}
              />
            </Link>
          </Section>
          <Section className="gy-pad" style={{ padding: "36px 40px 8px" }}>
            <Text
              className="gy-accent"
              style={{
                ...text,
                fontSize: "13px",
                lineHeight: "20px",
                fontWeight: 500,
                color: light.accent,
              }}
            >
              {props.eyebrow}
            </Text>
            <Text
              className="gy-ink gy-h1"
              style={{
                ...text,
                fontSize: "26px",
                lineHeight: "32px",
                fontWeight: 500,
                letterSpacing: "-0.02em",
                margin: "8px 0 0",
              }}
            >
              {props.heading}
            </Text>
          </Section>
          <Section className="gy-pad" style={{ padding: "12px 40px 36px" }}>
            {props.children}
          </Section>
          <Section className="gy-pad" style={{ padding: "0 40px 32px" }}>
            <Hr className="gy-line" style={{ borderColor: light.line, margin: "0 0 20px" }} />
            <Text
              className="gy-muted"
              style={{ ...text, fontSize: "13px", lineHeight: "20px", color: light.muted }}
            >
              {props.why}
            </Text>
            {props.links ? (
              <Text
                className="gy-muted"
                style={{
                  ...text,
                  fontSize: "13px",
                  lineHeight: "20px",
                  color: light.muted,
                  marginTop: "8px",
                }}
              >
                {props.links}
              </Text>
            ) : null}
          </Section>
        </Container>
        <Text
          className="gy-muted"
          style={{
            ...text,
            fontSize: "12px",
            lineHeight: "18px",
            color: light.muted,
            textAlign: "center",
            marginTop: "20px",
          }}
        >
          Graftyard · Git hosting compatible with GHES 3.22 · {"{{host}}"}
        </Text>
      </Body>
    </Html>
  );
}

export function P(props: { children: ReactNode; muted?: boolean }) {
  return (
    <Text
      className={props.muted ? "gy-muted" : "gy-ink"}
      style={{ ...text, color: props.muted ? light.muted : light.ink, margin: "12px 0 0" }}
    >
      {props.children}
    </Text>
  );
}

/** A strong name in running text: a login, a repository, a branch. */
export function B(props: { children: ReactNode }) {
  return <strong style={{ fontWeight: 600 }}>{props.children}</strong>;
}

export function Code(props: { children: ReactNode }) {
  return (
    <code
      className="gy-code"
      style={{
        fontFamily: mono,
        fontSize: "13px",
        backgroundColor: light.quote,
        color: light.ink,
        padding: "2px 6px",
        borderRadius: "4px",
        wordBreak: "break-all",
      }}
    >
      {props.children}
    </code>
  );
}

/** The comment or review body, quoted as the author wrote it (Markdown source, as plain text). */
export function Quote(props: { children: ReactNode }) {
  return (
    <Section
      className="gy-quote"
      style={{
        backgroundColor: light.quote,
        borderLeft: `3px solid ${light.accent}`,
        borderRadius: "4px",
        margin: "20px 0 0",
      }}
    >
      <Text
        className="gy-ink"
        style={{ ...text, padding: "14px 18px", whiteSpace: "pre-wrap", wordBreak: "break-word" }}
      >
        {props.children}
      </Text>
    </Section>
  );
}

/** The one action of a message: the site's pill button, ink on paper in light and leaf on green in dark. */
export function Action(props: { href: string; children: string }) {
  return (
    <Section style={{ margin: "28px 0 0" }}>
      <Button
        className="gy-btn"
        href={props.href}
        style={{
          backgroundColor: light.action,
          color: light.actionInk,
          fontFamily: font,
          fontSize: "15px",
          fontWeight: 500,
          borderRadius: "999px",
          padding: "13px 26px",
        }}
      >
        {props.children}
      </Button>
    </Section>
  );
}

/** A small pill label: a review verdict, a merged state. `warn` is the site's amber for changes requested. */
export function Chip(props: { children: ReactNode; warn?: boolean }) {
  return (
    <span
      className={props.warn ? "gy-warn" : "gy-chip"}
      style={{
        display: "inline-block",
        fontFamily: font,
        fontSize: "13px",
        lineHeight: "20px",
        fontWeight: 500,
        padding: "2px 10px",
        borderRadius: "999px",
        backgroundColor: props.warn ? light.warnBg : light.okBg,
        color: props.warn ? light.warn : light.accent,
      }}
    >
      {props.children}
    </span>
  );
}

/** A link in body text, in the accent. */
export function A(props: { href: string; children: ReactNode }) {
  return (
    <Link
      className="gy-accent"
      href={props.href}
      style={{ color: light.accent, textDecoration: "underline" }}
    >
      {props.children}
    </Link>
  );
}

function FooterLink(props: { href: string; children: ReactNode }) {
  return (
    <Link
      className="gy-muted"
      href={props.href}
      style={{ color: light.muted, textDecoration: "underline" }}
    >
      {props.children}
    </Link>
  );
}

export { FooterLink };

/** For a link that must fit on one line, such as a code the reader copies. */
export function Fallback(props: { href: string }) {
  return (
    <P muted>
      If the button does not work, paste this address into your browser:{" "}
      <A href={props.href}>{props.href}</A>
    </P>
  );
}
