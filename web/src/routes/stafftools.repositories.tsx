import { useState } from "react";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { HugeiconsIcon } from "@hugeicons/react";
import {
  Cancel01Icon,
  HistoryIcon,
  LockKeyIcon,
  RestoreBinIcon,
  SquareUnlock02Icon,
} from "@hugeicons/core-free-icons";
import { gyAdmin, type AuditAction, type DeletedRepo } from "@/areas/admin/graftyard-admin-api";
import {
  deletedReposQuery,
  preReceiveHooksQuery,
  repoAuditQuery,
  repoPreReceiveQuery,
  staffOrgsQuery,
  staffReposQuery,
  staffUsersQuery,
} from "@/areas/admin/queries";
import type { StaffRepo } from "@/areas/admin/stafftools-api";
import { ReasonDialog, Retention, retention, shownInline, day } from "@/areas/admin/undelete";
import { columns, Grid, send, StateBadge, useWrite, when } from "@/areas/admin/ui";
import { PageHeader, Panel } from "@/components/panel";
import { Region } from "@/components/region";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import {
  NativeSelect,
  NativeSelectOptGroup,
  NativeSelectOption,
} from "@/components/ui/native-select";

const TABS = ["all", "deleted"] as const;
type Tab = (typeof TABS)[number];
const full = (s: unknown) => (typeof s === "string" && s.includes("/") ? s : undefined);

export const Route = createFileRoute("/stafftools/repositories")({
  validateSearch: (
    s: Record<string, unknown>,
  ): { q?: string; repo?: string; audit?: string; tab?: Tab; owner?: string } => ({
    q: typeof s.q === "string" && s.q ? s.q : undefined,
    repo: full(s.repo),
    audit: full(s.audit),
    tab: s.tab === "deleted" ? "deleted" : undefined,
    owner: typeof s.owner === "string" && s.owner ? s.owner : undefined,
  }),
  loader: ({ context: { queryClient }, location }) => {
    const q = new URLSearchParams(location.searchStr);
    if (q.get("tab") === "deleted") {
      void queryClient.prefetchQuery(deletedReposQuery(q.get("owner") || "graftyard"));
      return;
    }
    void queryClient.prefetchQuery(staffReposQuery());
    const repo = q.get("repo");
    if (repo?.includes("/")) {
      const [owner, name] = repo.split("/") as [string, string];
      void queryClient.prefetchQuery(repoPreReceiveQuery(owner, name));
    }
    const audit = q.get("audit");
    if (audit?.includes("/")) {
      const [owner, name] = audit.split("/") as [string, string];
      void queryClient.prefetchQuery(repoAuditQuery(owner, name));
    }
  },
  component: Repos,
});

function Repos() {
  const { repo, audit, tab = "all", owner = "graftyard" } = Route.useSearch();
  return (
    <>
      <PageHeader
        title="Repositories"
        description="Every repository on the instance, with migration locks and site-admin unlocks. Deleted repositories can be restored for 90 days."
      />
      <div className="mb-3 flex gap-1 border-b text-sm" role="tablist">
        {TABS.map((t) => (
          <Link
            key={t}
            from={Route.fullPath}
            search={{ tab: t === "all" ? undefined : t }}
            role="tab"
            aria-selected={tab === t}
            className="text-muted-foreground aria-selected:border-primary aria-selected:text-foreground -mb-px border-b-2 border-transparent px-3 py-1.5 font-medium"
          >
            {t === "all" ? "Repositories" : "Deleted"}
          </Link>
        ))}
      </div>
      {tab === "deleted" ? (
        <Region name="deleted repositories" rows={4}>
          <Deleted key={owner} owner={owner} />
        </Region>
      ) : (
        <div className="flex flex-col gap-4">
          <Region name="repositories" rows={5}>
            <RepoGrid />
          </Region>
          {audit && (
            <Region name="repository audit" rows={3}>
              <Audit key={audit} fullName={audit} />
            </Region>
          )}
          {repo && (
            <Region name="repository pre-receive hooks" rows={3}>
              <RepoHooks key={repo} fullName={repo} />
            </Region>
          )}
        </div>
      )}
    </>
  );
}

const REPOS = staffReposQuery().queryKey;
const time = (at: string) =>
  new Date(at).toLocaleTimeString("en-GB", { timeStyle: "short", timeZone: "UTC" }) + " UTC";

function RepoGrid() {
  const { data } = useSuspenseQuery(staffReposQuery());
  const { q = "", repo, audit } = Route.useSearch();
  const navigate = Route.useNavigate();
  const [unlocking, setUnlocking] = useState<StaffRepo>();
  const col = columns<StaffRepo>();
  const cols = [
    col.accessor("full_name", {
      header: "Repository",
      cell: ({ row }) => (
        <span className="flex items-center gap-2">
          <Link
            to="/$owner/$repo"
            params={{ owner: row.original.owner.login, repo: row.original.name }}
            className="font-semibold hover:underline"
            onClick={(e) => e.stopPropagation()}
          >
            {row.original.full_name}
          </Link>
          {row.original.locked_by_migration && (
            <Badge
              variant="warning-light"
              size="sm"
              title={`Locked by migration ${row.original.locked_by_migration}`}
            >
              <HugeiconsIcon icon={LockKeyIcon} strokeWidth={2} />
              locked
            </Badge>
          )}
          {row.original.unlocked_until && (
            <Badge
              variant="info-light"
              size="sm"
              title={`Site-admin unlock until ${when(row.original.unlocked_until)}`}
              data-testid="unlocked-badge"
            >
              <HugeiconsIcon icon={SquareUnlock02Icon} strokeWidth={2} />
              unlocked until {time(row.original.unlocked_until)}
            </Badge>
          )}
          {row.original.full_name === repo && <Badge size="sm">selected</Badge>}
        </span>
      ),
    }),
    col.accessor((r) => r.visibility ?? "", {
      id: "visibility",
      header: "Visibility",
      cell: ({ getValue }) => (
        <StateBadge
          tone={
            getValue() === "public"
              ? "success-light"
              : getValue() === "internal"
                ? "info-light"
                : "outline"
          }
        >
          {getValue()}
        </StateBadge>
      ),
    }),
    col.accessor((r) => r.language ?? "", { id: "language", header: "Language" }),
    col.accessor((r) => r.size ?? 0, {
      id: "size",
      header: "Size",
      cell: ({ getValue }) => (
        <span className="whitespace-nowrap">{(getValue() / 1024).toFixed(1)} MB</span>
      ),
    }),
    col.accessor((r) => r.pushed_at ?? "", {
      id: "pushed",
      header: "Pushed",
      cell: ({ getValue }) => <span className="whitespace-nowrap">{when(getValue())}</span>,
    }),
    col.display({
      id: "actions",
      header: "",
      cell: ({ row }) => (
        <span className="flex justify-end gap-1.5" onClick={(e) => e.stopPropagation()}>
          {row.original.visibility === "private" && (
            <Button
              size="xs"
              variant="outline"
              aria-label={`${row.original.unlocked_until ? "Extend the unlock of" : "Unlock"} ${row.original.full_name}`}
              onClick={() => setUnlocking(row.original)}
            >
              <HugeiconsIcon icon={SquareUnlock02Icon} strokeWidth={2} />
              {row.original.unlocked_until ? "Extend" : "Unlock"}
            </Button>
          )}
          <Button
            size="xs"
            variant={audit === row.original.full_name ? "secondary" : "outline"}
            aria-label={`Audit ${row.original.full_name}`}
            onClick={() =>
              navigate({
                search: (p) => ({
                  ...p,
                  audit: p.audit === row.original.full_name ? undefined : row.original.full_name,
                }),
              })
            }
          >
            <HugeiconsIcon icon={HistoryIcon} strokeWidth={2} />
            Audit
          </Button>
        </span>
      ),
    }),
  ];
  return (
    <>
      <Grid
        rows={data}
        cols={cols}
        rowId={(r) => String(r.id)}
        search={q}
        onSearch={(v) => navigate({ search: (p) => ({ ...p, q: v || undefined }), replace: true })}
        placeholder="Search repositories"
        empty="No repositories match."
        onRowClick={(r) => navigate({ search: (p) => ({ ...p, repo: r.full_name }) })}
      />
      {unlocking && <UnlockRepo repo={unlocking} onClose={() => setUnlocking(undefined)} />}
    </>
  );
}

// The SiteAdmin bypass: a site admin who is not a member opens a private repository for a
// while. The row shows the unlock at once and drops it if the write fails.
function UnlockRepo({ repo, onClose }: { repo: StaffRepo; onClose: () => void }) {
  const queryClient = useQueryClient();
  const [owner, name] = [repo.owner.login, repo.name];
  const write = useWrite({
    run: async ({ reason, minutes }: { reason: string; minutes: number }) => {
      const before = queryClient.getQueryData(REPOS);
      const until = new Date(Date.now() + minutes * 60_000).toISOString();
      queryClient.setQueryData(REPOS, (old) =>
        old?.map((r) => (r.id === repo.id ? { ...r, unlocked_until: until } : r)),
      );
      try {
        return await send(
          gyAdmin.POST("/repos/{owner}/{repo}/unlock", {
            params: { path: { owner, repo: name } },
            body: { reason, minutes },
          }),
        );
      } catch (e) {
        queryClient.setQueryData(REPOS, before);
        throw e;
      }
    },
    invalidate: [REPOS, repoAuditQuery(owner, name).queryKey],
    success: (u) => `${repo.full_name} is unlocked for you until ${when(u.until)}`,
    onSuccess: onClose,
    onError: shownInline,
  });
  return (
    <ReasonDialog
      title={`Unlock ${repo.full_name}`}
      description="You get admin access to this private repository without being a member. The unlock and everything you do under it are audited on its chain with your login."
      submit="Unlock"
      minutes={60}
      onClose={onClose}
      run={(v) => write.mutateAsync(v)}
      error={write.error}
    />
  );
}

const ACTION_TONE: Record<AuditAction, "info-light" | "warning-light" | "success-light"> = {
  unlock: "info-light",
  bypass: "warning-light",
  undelete: "success-light",
};

// The site-admin entries on the repository's chain, newest first.
function Audit({ fullName }: { fullName: string }) {
  const [owner, repo] = fullName.split("/") as [string, string];
  const { data } = useSuspenseQuery(repoAuditQuery(owner, repo));
  return (
    <Panel
      title={`Site-admin audit on ${fullName}`}
      actions={
        <Link
          from={Route.fullPath}
          search={(p) => ({ ...p, audit: undefined })}
          className="text-muted-foreground flex items-center gap-1 text-xs hover:underline"
        >
          <HugeiconsIcon icon={Cancel01Icon} strokeWidth={2} className="size-3.5" />
          Close
        </Link>
      }
      flush
    >
      {data.length === 0 ? (
        <p className="text-muted-foreground p-4 text-sm">
          No site admin has unlocked, bypassed, or restored this repository.
        </p>
      ) : (
        <ul className="divide-y" data-testid="repo-audit">
          {data.map((e, i) => (
            <li key={`${e.at}-${i}`} className="flex flex-wrap items-start gap-3 px-4 py-2 text-sm">
              <span className="w-16 shrink-0 pt-0.5">
                <StateBadge tone={ACTION_TONE[e.action]}>{e.action}</StateBadge>
              </span>
              <div className="min-w-0 flex-1">
                <div>
                  <Link
                    to="/stafftools/users/$username"
                    params={{ username: e.admin }}
                    className="font-medium hover:underline"
                  >
                    {e.admin}
                  </Link>{" "}
                  <span className="text-muted-foreground">{e.reason}</span>
                </div>
                {e.until && (
                  <div className="text-muted-foreground text-xs">
                    Unlocked until {when(e.until)}
                  </div>
                )}
              </div>
              <span className="text-muted-foreground text-xs tabular-nums">{when(e.at)}</span>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}

// ---- Deleted ----

function OwnerPicker({ owner }: { owner: string }) {
  const { data: orgs } = useSuspenseQuery(staffOrgsQuery());
  const { data: users } = useSuspenseQuery(staffUsersQuery());
  const navigate = Route.useNavigate();
  const mark = (d: unknown) => (d ? " (deleted)" : "");
  return (
    <label className="flex items-center gap-2 text-xs">
      <span className="text-muted-foreground">Owner</span>
      <NativeSelect
        size="sm"
        aria-label="Owner"
        value={owner}
        onChange={(e) =>
          navigate({
            search: (p) => ({
              ...p,
              owner: e.target.value === "graftyard" ? undefined : e.target.value,
            }),
          })
        }
      >
        <NativeSelectOptGroup label="Organizations">
          {orgs.map((o) => (
            <NativeSelectOption key={o.login} value={o.login}>
              {o.login}
              {mark(o.deleted)}
            </NativeSelectOption>
          ))}
        </NativeSelectOptGroup>
        <NativeSelectOptGroup label="Users">
          {users.map((u) => (
            <NativeSelectOption key={u.login} value={u.login}>
              {u.login}
              {mark(u.deleted)}
            </NativeSelectOption>
          ))}
        </NativeSelectOptGroup>
      </NativeSelect>
    </label>
  );
}

function Deleted({ owner }: { owner: string }) {
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery(deletedReposQuery(owner));
  const [restoring, setRestoring] = useState<DeletedRepo>();
  const key = deletedReposQuery(owner).queryKey;
  // The row leaves the list at once and comes back if the server refuses.
  const undelete = useWrite({
    run: async ({ row, reason }: { row: DeletedRepo; reason: string }) => {
      const before = queryClient.getQueryData(key);
      queryClient.setQueryData(key, (old) => old?.filter((r) => r.id !== row.id));
      try {
        const [o, name] = row.full_name.split("/") as [string, string];
        return await send(
          gyAdmin.POST("/repos/{owner}/{repo}/undelete", {
            params: { path: { owner: o, repo: name } },
            body: { reason },
          }),
        );
      } catch (e) {
        queryClient.setQueryData(key, before);
        throw e;
      }
    },
    invalidate: [key, REPOS],
    success: (r) => `Restored ${r.full_name}`,
    onSuccess: () => setRestoring(undefined),
    onError: shownInline,
  });
  return (
    <Panel
      title={`Deleted repositories of ${owner} (${data.length})`}
      actions={
        <Region name="owners" fallback={null}>
          <OwnerPicker owner={owner} />
        </Region>
      }
      flush
    >
      {data.length === 0 ? (
        <p className="text-muted-foreground p-4 text-sm">{owner} has no deleted repositories.</p>
      ) : (
        <ul className="divide-y" data-testid="deleted-repos">
          {data.map((r) => {
            const ended = retention(r.retain_until).ended;
            return (
              <li
                key={r.id}
                className="flex flex-wrap items-center gap-3 px-4 py-2 text-sm"
                data-expired={ended || undefined}
              >
                <div className="min-w-0 flex-1">
                  <div className={ended ? "text-muted-foreground font-semibold" : "font-semibold"}>
                    {r.full_name}
                  </div>
                  <div className="text-muted-foreground text-xs">
                    Deleted {when(r.deleted_at)} by {r.deleted_by ?? "its owner"}
                  </div>
                </div>
                <span className="text-xs">
                  <Retention until={r.retain_until} />
                </span>
                {!ended && (
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={() => {
                      undelete.reset();
                      setRestoring(r);
                    }}
                  >
                    <HugeiconsIcon icon={RestoreBinIcon} strokeWidth={2} />
                    Undelete
                  </Button>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {restoring && (
        <ReasonDialog
          title={`Undelete ${restoring.full_name}?`}
          description={`Restores the repository with its history under its old name. Restorable until ${day(restoring.retain_until)}.`}
          submit="Undelete"
          onClose={() => setRestoring(undefined)}
          run={(v) => undelete.mutateAsync({ row: restoring, reason: v.reason })}
          error={undelete.error}
        />
      )}
    </Panel>
  );
}

// What each instance hook does on this repository. A repository admin overrides a hook
// that allows it, in the repository's settings.
function RepoHooks({ fullName }: { fullName: string }) {
  const [owner, repo] = fullName.split("/") as [string, string];
  const { data } = useSuspenseQuery(repoPreReceiveQuery(owner, repo));
  const { data: hooks } = useSuspenseQuery(preReceiveHooksQuery());
  return (
    <Panel
      title={`Pre-receive hooks on ${fullName}`}
      actions={
        <Link to="/stafftools/pre-receive-hooks" className="text-xs hover:underline">
          Edit instance hooks
        </Link>
      }
      flush
    >
      {data.length === 0 ? (
        <p className="text-muted-foreground p-4 text-sm">No pre-receive hooks on this instance.</p>
      ) : (
        <ul className="divide-y" data-testid="repo-hooks">
          {data.map((h) => {
            const global = hooks.find((g) => g.id === h.id);
            return (
              <li key={h.id} className="flex flex-wrap items-center gap-3 px-4 py-2 text-sm">
                <span className="min-w-0 flex-1 font-medium">{h.name}</span>
                <span className="text-muted-foreground text-xs">
                  {global?.allow_downstream_configuration
                    ? "Repository admins may override this."
                    : "Repositories cannot override this."}
                </span>
                <StateBadge
                  tone={
                    h.enforcement === "enabled"
                      ? "success-light"
                      : h.enforcement === "testing"
                        ? "warning-light"
                        : "outline"
                  }
                >
                  {h.enforcement}
                </StateBadge>
              </li>
            );
          })}
        </ul>
      )}
    </Panel>
  );
}
