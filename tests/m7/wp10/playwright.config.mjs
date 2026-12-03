// BF-82 against a hosted edge (`bf82.spec.mjs`): BF82_EDGE the edge, BF82_DIR the seed's out dir, BF82_SHOTS where
// screenshots and the case log go.
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  testMatch: /bf82\.spec\.mjs/,
  timeout: 300_000,
  expect: { timeout: 30_000 },
  workers: 1,
  reporter: [["list"]],
  use: {
    actionTimeout: 30_000,
    baseURL: process.env.BF82_EDGE,
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 2,
    launchOptions: { executablePath: process.env.CHROMIUM ?? "/usr/sbin/chromium" },
  },
});
