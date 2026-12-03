import { useState } from "react";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useMutation } from "@tanstack/react-query";
import { useForm } from "@tanstack/react-form";
import { MailSend01Icon, UserAdd01Icon } from "@hugeicons/core-free-icons";
import { AuthCard } from "@/areas/account/auth-shell";
import { applyServerErrors, failed, TextField } from "@/areas/account/kit";
import { call } from "@/areas/account/queries";
import { ui } from "@/areas/account/ui-api";
import { Button } from "@/components/ui/button";

// Signup (M7-WP9): a login, an email, and a password. The account cannot sign in until the
// link mailed to the address is opened (`/login/verify`).
export const Route = createFileRoute("/signup")({ component: SignupPage });

function SignupPage() {
  const [sent, setSent] = useState<string>();
  const signup = useMutation({
    mutationFn: (v: { login: string; email: string; password: string }) =>
      call(ui.POST("/signup", { body: v })),
  });
  const form = useForm({
    defaultValues: { login: "", email: "", password: "" },
    onSubmit: async ({ value }) => {
      try {
        const r = await signup.mutateAsync({ ...value, login: value.login.trim() });
        setSent(r.email);
      } catch (e) {
        if (!applyServerErrors(form, e, { login: "login", email: "email", password: "password" }))
          failed("Creating the account", e);
      }
    },
  });
  if (sent) {
    return (
      <AuthCard
        icon={MailSend01Icon}
        title="Check your email"
        subtitle={
          <>
            We sent a link to <span className="text-foreground font-medium">{sent}</span>.
          </>
        }
        footer={
          <>
            Wrong address?{" "}
            <button
              type="button"
              className="text-primary hover:underline"
              onClick={() => setSent(undefined)}
            >
              Start again
            </button>
          </>
        }
      >
        <p className="text-sm" data-testid="signup-sent">
          Open the link to confirm your address and finish creating your account. It works once and
          expires in 24 hours.
        </p>
      </AuthCard>
    );
  }
  return (
    <AuthCard
      icon={UserAdd01Icon}
      title="Create your account"
      footer={
        <>
          Already have an account?{" "}
          <Link to="/login" className="text-primary hover:underline">
            Sign in
          </Link>
        </>
      }
    >
      <form
        noValidate
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          void form.handleSubmit();
        }}
        data-testid="signup-form"
      >
        <form.Field
          name="login"
          validators={{ onSubmit: ({ value }) => (value.trim() ? undefined : "Choose a username") }}
        >
          {(field) => (
            <TextField field={field} label="Username" autoComplete="username" autoFocus />
          )}
        </form.Field>
        <form.Field
          name="email"
          validators={{
            onSubmit: ({ value }) => (value.includes("@") ? undefined : "Enter your email address"),
          }}
        >
          {(field) => (
            <TextField field={field} label="Email address" type="email" autoComplete="email" />
          )}
        </form.Field>
        <form.Field
          name="password"
          validators={{
            onSubmit: ({ value }) => (value.length >= 8 ? undefined : "Use at least 8 characters"),
          }}
        >
          {(field) => (
            <TextField
              field={field}
              label="Password"
              type="password"
              autoComplete="new-password"
              description="At least 8 characters."
            />
          )}
        </form.Field>
        <form.Subscribe selector={(s) => s.isSubmitting}>
          {(submitting) => (
            <Button type="submit" disabled={submitting} className="w-full">
              {submitting ? "Creating…" : "Create account"}
            </Button>
          )}
        </form.Subscribe>
      </form>
    </AuthCard>
  );
}
