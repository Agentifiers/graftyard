import { useState } from "react";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useMutation } from "@tanstack/react-query";
import { useForm } from "@tanstack/react-form";
import {
  Alert02Icon,
  CheckmarkCircle02Icon,
  LockPasswordIcon,
  MailSend01Icon,
} from "@hugeicons/core-free-icons";
import { AuthCard } from "@/areas/account/auth-shell";
import { applyServerErrors, failed, TextField } from "@/areas/account/kit";
import { call } from "@/areas/account/queries";
import { ui } from "@/areas/account/ui-api";
import { ApiError } from "@/api/client";
import { Button } from "@/components/ui/button";

// Password reset (M7-WP9). Without a code it asks for a username or address and mails a
// link; with the link's `account` and `code` it sets a new password once. The mock's code
// is "reset-me".
type Search = { account?: string; code?: string };

export const Route = createFileRoute("/login/reset")({
  validateSearch: (s: Record<string, unknown>): Search => ({
    account:
      typeof s.account === "string" || typeof s.account === "number"
        ? String(s.account)
        : undefined,
    code: typeof s.code === "string" ? s.code : undefined,
  }),
  component: ResetPage,
});

function ResetPage() {
  const { account, code } = Route.useSearch();
  return account && code ? <NewPassword account={account} code={code} /> : <RequestLink />;
}

function RequestLink() {
  const [sent, setSent] = useState(false);
  const request = useMutation({
    mutationFn: (login: string) => call(ui.POST("/login/reset", { body: { login } })),
  });
  const form = useForm({
    defaultValues: { login: "" },
    onSubmit: async ({ value }) => {
      try {
        await request.mutateAsync(value.login.trim());
        setSent(true);
      } catch (e) {
        failed("Sending the reset link", e);
      }
    },
  });
  if (sent) {
    return (
      <AuthCard
        icon={MailSend01Icon}
        title="Check your email"
        footer={
          <Link to="/login" className="text-primary hover:underline">
            Back to sign in
          </Link>
        }
      >
        <p className="text-sm" data-testid="reset-sent">
          If that account has a verified address, a reset link is on its way. It works once and
          expires in 1 hour.
        </p>
      </AuthCard>
    );
  }
  return (
    <AuthCard
      icon={LockPasswordIcon}
      title="Reset your password"
      subtitle="We will email you a link to choose a new one."
      footer={
        <Link to="/login" className="text-primary hover:underline">
          Back to sign in
        </Link>
      }
    >
      <form
        noValidate
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          void form.handleSubmit();
        }}
        data-testid="reset-request-form"
      >
        <form.Field
          name="login"
          validators={{
            onSubmit: ({ value }) => (value.trim() ? undefined : "Enter your username or email"),
          }}
        >
          {(field) => (
            <TextField
              field={field}
              label="Username or email address"
              autoComplete="username"
              autoFocus
            />
          )}
        </form.Field>
        <form.Subscribe selector={(s) => s.isSubmitting}>
          {(submitting) => (
            <Button type="submit" disabled={submitting} className="w-full">
              {submitting ? "Sending…" : "Send reset link"}
            </Button>
          )}
        </form.Subscribe>
      </form>
    </AuthCard>
  );
}

function NewPassword({ account, code }: { account: string; code: string }) {
  const [done, setDone] = useState(false);
  const [gone, setGone] = useState(false);
  const reset = useMutation({
    mutationFn: (password: string) =>
      call(ui.PUT("/login/reset", { body: { account, code, password } })),
  });
  const form = useForm({
    defaultValues: { password: "", confirm: "" },
    onSubmit: async ({ value }) => {
      try {
        await reset.mutateAsync(value.password);
        setDone(true);
      } catch (e) {
        if (e instanceof ApiError && e.status === 410) setGone(true);
        else if (!applyServerErrors(form, e, { password: "password" }))
          failed("Setting the password", e);
      }
    },
  });
  if (done) {
    return (
      <AuthCard
        icon={CheckmarkCircle02Icon}
        title="Password changed"
        subtitle="Every other session was signed out."
      >
        <div className="flex flex-col gap-2" data-testid="reset-done">
          <Button render={<Link to="/login" />}>Sign in</Button>
        </div>
      </AuthCard>
    );
  }
  if (gone) {
    return (
      <AuthCard
        icon={Alert02Icon}
        title="This link has expired"
        subtitle="A reset link works once and lasts 1 hour."
      >
        <div className="flex flex-col gap-2" data-testid="reset-gone">
          <Button render={<Link to="/login/reset" />}>Send a new link</Button>
        </div>
      </AuthCard>
    );
  }
  return (
    <AuthCard icon={LockPasswordIcon} title="Choose a new password">
      <form
        noValidate
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          void form.handleSubmit();
        }}
        data-testid="reset-form"
      >
        <form.Field
          name="password"
          validators={{
            onSubmit: ({ value }) => (value.length >= 8 ? undefined : "Use at least 8 characters"),
          }}
        >
          {(field) => (
            <TextField
              field={field}
              label="New password"
              type="password"
              autoComplete="new-password"
              autoFocus
            />
          )}
        </form.Field>
        <form.Field
          name="confirm"
          validators={{
            onSubmit: ({ value, fieldApi }) =>
              value === fieldApi.form.getFieldValue("password")
                ? undefined
                : "The passwords do not match",
          }}
        >
          {(field) => (
            <TextField
              field={field}
              label="Confirm new password"
              type="password"
              autoComplete="new-password"
            />
          )}
        </form.Field>
        <form.Subscribe selector={(s) => s.isSubmitting}>
          {(submitting) => (
            <Button type="submit" disabled={submitting} className="w-full">
              {submitting ? "Saving…" : "Set password"}
            </Button>
          )}
        </form.Subscribe>
      </form>
    </AuthCard>
  );
}
