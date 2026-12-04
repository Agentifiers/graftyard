// Renders every email template to HTML and plain text in `web/emails/out/`, which the `Email` consumer includes at
// compile time (`crates/git/src/email.rs`), so no React runs on the send path. `--check` renders to memory and fails
// when a committed file differs, as `npm run check` runs it.
//
//   node emails/build.mjs           # write out/
//   node emails/build.mjs --check   # fail on a stale out/
//   node emails/build.mjs --preview DIR   # also write DIR/<name>.html with sample values filled in

import { mkdtemp, readFile, rm, writeFile, mkdir } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build } from "esbuild";

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, "out");
const args = process.argv.slice(2);
const check = args.includes("--check");
const previewDir = args.includes("--preview") ? args[args.indexOf("--preview") + 1] : null;

// Inside web/ so the bundle resolves react-email from web/node_modules; node_modules is gitignored.
await mkdir(join(here, "../node_modules/.cache"), { recursive: true });
const tmp = await mkdtemp(join(here, "../node_modules/.cache/gy-emails-"));
try {
  const bundle = join(tmp, "templates.mjs");
  await build({
    entryPoints: [join(here, "templates.tsx")],
    bundle: true,
    platform: "node",
    format: "esm",
    jsx: "automatic",
    outfile: bundle,
    packages: "external",
    absWorkingDir: join(here, ".."),
    logLevel: "warning",
  });
  const { templates, render, samples } = await import(pathToFileURL(bundle).href);
  let stale = 0;
  if (!check) await mkdir(out, { recursive: true });
  for (const [name, element] of Object.entries(templates)) {
    const html = await render(element);
    const text = await render(element, { plainText: true });
    // BF-81: the plain-text part carries every link the HTML part has; the logo's link home is the footer's {{host}}.
    for (const [, attr] of html.matchAll(/href="([^"]*)"/g)) {
      const href = attr.replaceAll("&amp;", "&");
      const want = href === "https://{{host}}/" ? "{{host}}" : href;
      if (!text.includes(want)) {
        console.error(`web/emails: ${name}'s plain-text part lacks the link ${want}`);
        stale++;
      }
    }
    for (const [file, body] of [
      [`${name}.html`, html],
      [`${name}.txt`, text + "\n"],
    ]) {
      const path = join(out, file);
      if (check) {
        const have = await readFile(path, "utf8").catch(() => null);
        if (have !== body) {
          console.error(`web/emails/out/${file} is stale: run npm run emails`);
          stale++;
        }
      } else {
        await writeFile(path, body);
      }
    }
    if (previewDir) {
      await mkdir(previewDir, { recursive: true });
      const fill = (s) =>
        s.replace(
          /\{\{(\w+)\}\}/g,
          (_, k) => samples[name]?.[k] ?? samples.common[k] ?? `{{${k}}}`,
        );
      // The logo is served by the install; a preview inlines it so it renders with no server.
      const logo = `data:image/png;base64,${(await readFile(join(here, "../public/assets/email-logo-v1.png"))).toString("base64")}`;
      await writeFile(
        join(previewDir, `${name}.html`),
        fill(html).replace(/https:\/\/[^"]*\/assets\/email-logo-v1\.png/g, logo),
      );
      await writeFile(join(previewDir, `${name}.txt`), fill(text));
    }
  }
  if (stale) process.exit(1);
  console.log(
    `${Object.keys(templates).length} templates ${check ? "match out/" : "written to web/emails/out/"}`,
  );
} finally {
  await rm(tmp, { recursive: true, force: true });
}
