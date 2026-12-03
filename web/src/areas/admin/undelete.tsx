import { useState, type ReactNode } from "react";
import { useQueryClient, useSuspenseQuery, type QueryKey } from "@tanstack/react-query";
import { useForm } from "@tanstack/react-form";
import { HugeiconsIcon } from "@hugeicons/react";
import { AlertCircleIcon, Delete02Icon, RestoreBinIcon } from "@hugeicons/core-free-icons";
import { ApiError } from "@/api/client";
import { userQuery } from "@/areas/core/queries";
import { Alert, AlertDescription, AlertTitle } from "@/components/reui/alert";
import { Badge } from "@/components/reui/badge";
import { Panel } from "@/components/panel";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  DAY_MS,
  gyAdmin,
  RETENTION_DAYS,
  type AdminAccount,
  type Tombstone,
} from "./graftyard-admin-api";
import {
  adminAccountQuery,
  deletedReposQuery,
  staffOrgsQuery,
  staffReposQuery,
  staffUserQuery,
  staffUsersQuery,
} from "./queries";
import { FieldsError, message, send, showFieldErrors, TextField, useWrite, when } from "./ui";

// M7-WP13 on the console: the 90-day retention of a tombstoned repository, user, or org,
// the reason every site-admin write carries, and an account's delete and undelete.

export const day = (at: string) =>
  new Date(at).toLocaleDateString("en-GB", { dateStyle: "medium", timeZone: "UTC" });

export function retention(retainUntil: string, now = Date.now()) {
  const ms = Date.parse(retainUntil) - now;
  return { ended: ms <= 0, days: Math.ceil(ms / DAY_MS) };
}

export function Retention({ until }: { until: string }) {
  const r = retention(until);
  return r.ended ? (
    <span className="flex items-center gap-2" data-testid="retention">
      <Badge variant="destructive-light" size="sm">
        retention ended
      </Badge>
      <span className="text-muted-foreground text-xs">on {day(until)}</span>
    </span>
  ) : (
    <span data-testid="retention">
      restorable until {day(until)}{" "}
      <span className={r.days <= 7 ? "text-destructive" : "text-muted-foreground"}>
        ({r.days} {r.days === 1 ? "day" : "days"} left)
      </span>
    </span>
  );
}

// A refusal the dialog shows itself (a 409's message, a 422 on the reason) needs no toast.
export const shownInline = (e: unknown) =>
  e instanceof ApiError && (e.status === 409 || e.status === 422);

// A dialog for one site-admin write that needs a reason, and optionally a duration in
// minutes or the login typed out. `run` throws on failure; the dialog stays open with the
// error under the form.
export function ReasonDialog({
  title,
  description,
  submit,
  destructive,
  confirm,
  minutes,
  children,
  onClose,
  run,
  error,
}: {
  title: ReactNode;
  description: ReactNode;
  submit: string;
  destructive?: boolean;
  confirm?: string;
  // The default duration; set only for a write that takes one.
  minutes?: number;
  children?: ReactNode;
  onClose: () => void;
  run: (v: { reason: string; minutes: number }) => Promise<unknown>;
  error: unknown;
}) {
  const [typed, setTyped] = useState("");
  const form = useForm({
    defaultValues: { reason: "", minutes: String(minutes ?? "") },
    onSubmit: ({ value }) =>
      run({ reason: value.reason.trim(), minutes: Number(value.minutes) }).catch((e) =>
        showFieldErrors(e, form, { reason: "reason", minutes: "minutes" }),
      ),
  });
  const onField =
    error instanceof FieldsError &&
    error.fields.some((f) => f.field === "reason" || f.field === "minutes");
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="rounded-sm sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        {children}
        <form
          id="reason-form"
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void form.handleSubmit();
          }}
        >
          <form.Field
            name="reason"
            validators={{
              onSubmit: ({ value }) => (!value.trim() ? "A reason is required." : undefined),
            }}
          >
            {(field) => (
              <TextField
                field={field}
                label="Reason"
                placeholder="Ticket or incident, kept in the audit entry"
                description="Recorded on the chain with your login."
              />
            )}
          </form.Field>
          {minutes !== undefined && (
            <form.Field
              name="minutes"
              validators={{
                onSubmit: ({ value }) =>
                  /^\d+$/.test(value.trim()) && Number(value) >= 1 && Number(value) <= 120
                    ? undefined
                    : "Enter 1 to 120 minutes.",
              }}
            >
              {(field) => (
                <TextField
                  field={field}
                  label="Duration in minutes"
                  type="number"
                  description="1 to 120. The unlock ends on its own."
                />
              )}
            </form.Field>
          )}
          {confirm && (
            <label className="flex flex-col gap-1.5 text-sm">
              <span>
                Type <strong>{confirm}</strong> to confirm
              </span>
              <Input
                aria-label="Type the login to confirm"
                className="rounded-sm"
                value={typed}
                onChange={(e) => setTyped(e.target.value)}
              />
            </label>
          )}
        </form>
        {error != null && !onField && (
          <Alert variant="destructive" data-testid="dialog-error">
            <HugeiconsIcon icon={AlertCircleIcon} strokeWidth={2} />
            <AlertTitle className="line-clamp-none">
              {error instanceof ApiError && error.status === 409 ? "Refused" : "Failed"}
            </AlertTitle>
            <AlertDescription>{message(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <form.Subscribe selector={(s) => s.isSubmitting}>
            {(busy) => (
              <Button
                type="submit"
                form="reason-form"
                size="sm"
                variant={destructive ? "destructive" : "default"}
                disabled={busy || (!!confirm && typed !== confirm)}
              >
                {submit}
              </Button>
            )}
          </form.Subscribe>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

// ---- Accounts ----

// An account's delete and undelete show at once on every read that names it, and roll
// back on failure.
function usePatchAccount(login: string) {
  const queryClient = useQueryClient();
  const keys: QueryKey[] = [
    adminAccountQuery(login).queryKey,
    staffUserQuery(login).queryKey,
    staffUsersQuery().queryKey,
    staffOrgsQuery().queryKey,
  ];
  return (deleted: Tombstone | null) => {
    const before = keys.map((k) => queryClient.getQueryData(k));
    const one = <T extends { deleted: Tombstone | null }>(old: T | undefined) =>
      old && { ...old, deleted };
    const many = <T extends { login: string; deleted: Tombstone | null }>(old: T[] | undefined) =>
      old?.map((x) => (x.login === login ? { ...x, deleted } : x));
    queryClient.setQueryData(adminAccountQuery(login).queryKey, one);
    queryClient.setQueryData(staffUserQuery(login).queryKey, one);
    queryClient.setQueryData(staffUsersQuery().queryKey, many);
    queryClient.setQueryData(staffOrgsQuery().queryKey, many);
    return () => keys.forEach((k, i) => queryClient.setQueryData(k, before[i]));
  };
}

const accountReads = (login: string): QueryKey[] => [
  adminAccountQuery(login).queryKey,
  staffUserQuery(login).queryKey,
  staffUsersQuery().queryKey,
  staffOrgsQuery().queryKey,
  staffReposQuery().queryKey,
  deletedReposQuery(login).queryKey,
  ["enterprise"],
];

const noun = (a: AdminAccount) => (a.kind === "user" ? "user" : "organization");

// The banner a tombstoned account shows, with its undelete. Renders nothing for a live one.
export function DeletedBanner({ login }: { login: string }) {
  const { data: a } = useSuspenseQuery(adminAccountQuery(login));
  const [open, setOpen] = useState(false);
  const patch = usePatchAccount(login);
  const undelete = useWrite({
    run: async (reason: string) => {
      const undo = patch(null);
      try {
        return await send(
          gyAdmin.POST("/accounts/{login}/undelete", {
            params: { path: { login } },
            body: { reason },
          }),
        );
      } catch (e) {
        undo();
        throw e;
      }
    },
    invalidate: accountReads(login),
    success: `Restored ${login}`,
    onSuccess: () => setOpen(false),
    onError: shownInline,
  });
  if (!a.deleted) return null;
  const r = retention(a.deleted.retain_until);
  return (
    <Alert variant={r.ended ? "destructive" : "warning"} data-testid="deleted-banner">
      <HugeiconsIcon icon={Delete02Icon} strokeWidth={2} />
      <AlertTitle className="line-clamp-none">
        Deleted on {when(a.deleted.deleted_at)} by {a.deleted.deleted_by},{" "}
        {r.ended
          ? `retention ended ${day(a.deleted.retain_until)}`
          : `restorable until ${day(a.deleted.retain_until)}`}
      </AlertTitle>
      <AlertDescription>
        {r.ended
          ? `The ${noun(a)} is purged and can no longer be restored.`
          : `${r.days} ${r.days === 1 ? "day" : "days"} left. ${
              a.kind === "user"
                ? "Their repositories are hidden and their sessions and tokens are refused."
                : "Its repositories are hidden."
            } An undelete restores the ${noun(a)} with its history, sessions, and tokens.`}
        {!r.ended && (
          <Button
            size="sm"
            className="mt-1"
            onClick={() => {
              undelete.reset();
              setOpen(true);
            }}
          >
            <HugeiconsIcon icon={RestoreBinIcon} strokeWidth={2} data-icon="inline-start" />
            Undelete
          </Button>
        )}
      </AlertDescription>
      {open && (
        <ReasonDialog
          title={`Undelete ${login}?`}
          description={`Restores the ${noun(a)} and its repositories. The audit entry names you.`}
          submit="Undelete"
          onClose={() => setOpen(false)}
          run={(v) => undelete.mutateAsync(v.reason)}
          error={undelete.error}
        />
      )}
    </Alert>
  );
}

// The danger zone of a live account: a tombstone kept 90 days. Renders nothing once deleted.
export function DeleteAccount({ login }: { login: string }) {
  const { data: a } = useSuspenseQuery(adminAccountQuery(login));
  const { data: me } = useSuspenseQuery(userQuery());
  const [open, setOpen] = useState(false);
  const patch = usePatchAccount(login);
  const remove = useWrite({
    run: async (reason: string) => {
      const now = Date.now();
      const undo = patch({
        deleted_at: new Date(now).toISOString(),
        retain_until: new Date(now + RETENTION_DAYS * DAY_MS).toISOString(),
        deleted_by: me.login,
      });
      try {
        return await send(
          gyAdmin.DELETE("/accounts/{login}", { params: { path: { login } }, body: { reason } }),
        );
      } catch (e) {
        undo();
        throw e;
      }
    },
    invalidate: accountReads(login),
    success: `Deleted ${login}. It can be restored for ${RETENTION_DAYS} days.`,
    onSuccess: () => setOpen(false),
    onError: shownInline,
  });
  if (a.deleted) return null;
  return (
    <Panel title="Danger zone" className="border-destructive/40">
      <div className="flex flex-wrap items-center gap-3">
        <div className="min-w-0 flex-1 text-sm">
          <div className="font-medium">Delete this {noun(a)}</div>
          <div className="text-muted-foreground">
            {a.kind === "user"
              ? "Their repositories are hidden and their sessions and tokens are refused at once."
              : "Its repositories are hidden at once."}{" "}
            A site admin can undelete it for {RETENTION_DAYS} days; after that it is purged.
          </div>
        </div>
        <Button
          size="sm"
          variant="destructive"
          disabled={me.login === login}
          title={me.login === login ? "You cannot delete your own account." : undefined}
          onClick={() => {
            remove.reset();
            setOpen(true);
          }}
        >
          <HugeiconsIcon icon={Delete02Icon} strokeWidth={2} data-icon="inline-start" />
          Delete account
        </Button>
      </div>
      {open && (
        <ReasonDialog
          title={`Delete ${login}?`}
          description={`The ${noun(a)} is kept as a tombstone for ${RETENTION_DAYS} days.`}
          submit="Delete account"
          destructive
          confirm={login}
          onClose={() => setOpen(false)}
          run={(v) => remove.mutateAsync(v.reason)}
          error={remove.error}
        />
      )}
    </Panel>
  );
}
