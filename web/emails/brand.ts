// The graftyard.com brand in email terms (`site/src/layouts/Page.astro`): the dark green ground, the paper ink, the
// leaf accent, Geist with system fallbacks, sharp corners and pill buttons. Light is the site's light palette; dark is
// its default one. Every colour a template paints comes from here, so a dark override in `layout.tsx` can name it.

export const light = {
  page: "#e9ece7",
  card: "#f6f7f3",
  ink: "#0f2a1d",
  muted: "#596b60",
  accent: "#4f7a1f",
  line: "#d9ddd5",
  quote: "#eceee8",
  action: "#0f2a1d",
  actionInk: "#f6f7f3",
  warn: "#a14b0c",
  warnBg: "#f6e6d8",
  okBg: "#e3edcf",
};

export const dark = {
  page: "#0a1f15",
  card: "#0f2a1d",
  ink: "#f6f7f3",
  muted: "#a9b5ac",
  accent: "#9cc253",
  line: "#24463a",
  quote: "#16352a",
  action: "#9cc253",
  actionInk: "#0f2a1d",
  warn: "#f0a868",
  warnBg: "#3a2e1c",
  okBg: "#22401f",
};

/** The band the logo sits on, the same in both schemes: the logo's branches take the ink on it, as on the site. */
export const band = "#0f2a1d";

export const font = `Geist, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif`;
export const mono = `"Geist Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace`;

/** Geist's latin subset, the file graftyard.com loads; clients that drop `@font-face` use the system fallbacks. */
export const geistLatin = "https://fonts.gstatic.com/s/geist/v5/gyByhwUxId8gMEwcGFWNOITd.woff2";

/** The logo on the band, served by the install's own web assets (`web/public/assets/email-logo-v1.png`). */
export const logoPath = "/assets/email-logo-v1.png";
