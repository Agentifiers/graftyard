import type { AuditEntry, DeletedRepo, Unlock } from "@/areas/admin/graftyard-admin-api";
import { repository, user, users, type Repository } from "../world";
import { db as core } from "./core-db";
import { findAccount, tombstone, viewer } from "./admin-db";
import { daysAgo, iso } from "./admin-time";

// M7-WP13's store: repositories tombstoned on their owner's chain, kept 90 days from
// their delete; the SiteAdmin unlocks that let a site admin past a private repository's
// permissions for a while; and the site-admin audit entries on each repository's chain,
// newest first. Seeds are dated from the page load so every state shows on any day.

type Deleted = { record: Repository; deleted_at: string; retain_until: string; by: string | null };

const deleted: Deleted[] = [];

function seedDeleted(record: Repository, days: number, by: string | null) {
  const t = tombstone(daysAgo(days), by ?? "");
  deleted.push({ record, deleted_at: t.deleted_at, retain_until: t.retain_until, by });
}

const old = (
  name: string,
  description: string,
  owner = users.org,
  visibility: "public" | "private" = "private",
) =>
  repository(name, description, visibility, {
    language: "Rust",
    stars: 0,
    topics: [],
    pushed: daysAgo(120),
    owner,
  });

// In its window: 60 days left.
seedDeleted(
  old("old-site", "The marketing site before it moved to web.", users.org, "public"),
  30,
  "devi",
);
// Day 91: purged by now, so it can no longer come back.
seedDeleted(old("spike-quic", "QUIC transport spike, abandoned."), 91, "mira");
// In its window, but a live graftyard/raft took the name since, so an undelete is refused.
seedDeleted(old("raft", "The first Raft prototype."), 40, "tomas");
// In its window, but its owner is deleted, so the org comes back first.
seedDeleted(
  old(
    "buildkite-shim",
    "Buildkite to Actions shim.",
    user("legacy-tools", "Legacy tools", "Organization"),
  ),
  20,
  "mira",
);
// Deleted by its owner, not by a site admin.
seedDeleted(old("notes", "Scratch notes.", user("noor", "Noor Haddad")), 15, null);

export const deletedFor = (owner: string): DeletedRepo[] =>
  deleted
    .filter((d) => d.record.owner.login.toLowerCase() === owner.toLowerCase())
    .sort((a, b) => b.deleted_at.localeCompare(a.deleted_at))
    .map((d) => ({
      id: d.record.id,
      name: d.record.name,
      full_name: d.record.full_name,
      deleted_at: d.deleted_at,
      retain_until: d.retain_until,
      deleted_by: d.by,
    }));

export const findDeleted = (owner: string, name: string) =>
  deleted.find((d) => d.record.full_name.toLowerCase() === `${owner}/${name}`.toLowerCase());

// Why a deleted repository cannot come back now, or undefined when it can.
export function undeleteRefusal(d: Deleted, now = Date.now()) {
  if (Date.parse(d.retain_until) <= now) {
    return `The retention window ended on ${d.retain_until.slice(0, 10)}; the repository can no longer be restored`;
  }
  const owner = d.record.owner.login;
  if (findAccount(owner)?.deleted) {
    return `${owner} is deleted. Undelete the account before its repositories.`;
  }
  if (core.repo(owner, d.record.name)) {
    return `${d.record.full_name} already exists. Rename or delete it before restoring this one.`;
  }
  return undefined;
}

export function undeleteRepo(d: Deleted, reason: string) {
  deleted.splice(deleted.indexOf(d), 1);
  core.addRepo(d.record);
  record(d.record.full_name, { action: "undelete", reason });
}

// ---- Unlocks and the audit chain ----

const unlocks = new Map<string, Unlock>();
const audits = new Map<string, AuditEntry[]>();

const k = (fullName: string) => fullName.toLowerCase();

function record(fullName: string, entry: Omit<AuditEntry, "at" | "admin">, admin = viewer) {
  const list = audits.get(k(fullName)) ?? [];
  list.unshift({ at: new Date().toISOString(), admin, ...entry });
  audits.set(k(fullName), list);
}

export const auditFor = (fullName: string) => audits.get(k(fullName)) ?? [];

export function unlockedUntil(fullName: string, now = Date.now()) {
  const u = unlocks.get(k(fullName));
  return u && Date.parse(u.until) > now ? u.until : null;
}

export function unlock(fullName: string, reason: string, minutes: number): Unlock {
  const u = { until: iso(Date.now() + minutes * 60_000), admin: viewer, reason };
  unlocks.set(k(fullName), u);
  record(fullName, { action: "unlock", reason, until: u.until });
  return u;
}

// graftyard/raft is private and has a history of site-admin access.
{
  const at = (days: number, hours = 0) => iso(Date.now() - days * 86_400_000 - hours * 3_600_000);
  audits.set(k("graftyard/raft"), [
    {
      at: at(2, 3),
      admin: "devi",
      action: "bypass",
      reason: "Read the learner log for incident INC-212; Devi is not a raft collaborator.",
    },
    {
      at: at(2, 4),
      admin: "devi",
      action: "unlock",
      reason: "INC-212: learner stuck behind a compacted snapshot.",
      until: at(2, 3),
    },
    {
      at: at(19),
      admin: "mira",
      action: "bypass",
      reason: "Removed a leaked deploy key the owners could not reach.",
    },
    {
      at: at(19, 1),
      admin: "mira",
      action: "unlock",
      reason: "Security report SR-40: leaked deploy key.",
      until: at(18, 23),
    },
  ]);
}
