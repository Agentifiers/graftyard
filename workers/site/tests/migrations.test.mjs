// The site script's migrations per script (`workers/site/migrations.mjs`): every class lands exactly once whatever
// path a script took. Run with `node --test 'workers/site/tests/*.test.mjs'`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { applied, migrations } from "../migrations.mjs";

const classes = (tag, ssh, has) => {
  const list = migrations(tag, ssh, has);
  const steps = applied(tag, list);
  return list.filter((m) => steps.includes(m.tag)).flatMap((m) => m.new_sqlite_classes);
};

test("a new script gets every class once, SshFront only with SSH", () => {
  assert.deepEqual(classes(undefined, false, false), ["Member", "Registry", "GitShard", "HookSequencer", "SearchShard",
    "Inbox", "LogRelay", "RunnerBroker", "RateCounter"]);
  assert.equal(classes(undefined, true, false).filter((c) => c === "SshFront").length, 1);
});

test("a v5 script gains RateCounter, and SshFront too when SSH turns on", () => {
  assert.deepEqual(classes("v5", false, false), ["RateCounter"]);
  assert.deepEqual(classes("v5", true, false), ["SshFront", "RateCounter"]);
});

test("an SSH script at v6 gains only RateCounter, with or without SSH in this deploy", () => {
  assert.deepEqual(classes("v6", true, true), ["RateCounter"]);
  assert.deepEqual(classes("v6", false, true), ["RateCounter"]);
});

test("a v7 script that turns SSH on later gains SshFront after v7, once", () => {
  assert.deepEqual(classes("v7", true, false), ["SshFront"]);
  // Its next deploys, with or without SSH, find their tag in the list and apply nothing.
  assert.deepEqual(classes("v8", true, true), []);
  assert.deepEqual(classes("v8", false, true), []);
});

test("a v7 script that came through v6, or never turns SSH on, applies nothing", () => {
  assert.deepEqual(classes("v7", true, true), []);
  assert.deepEqual(classes("v7", false, false), []);
});
