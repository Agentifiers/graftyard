import { useState } from "react";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useMutation } from "@tanstack/react-query";
import { useForm } from "@tanstack/react-form";
import { CheckmarkCircle02Icon, Login01Icon, SmartPhone01Icon } from "@hugeicons/core-free-icons";
import { AuthCard } from "@/areas/account/auth-shell";
import { failed, TextField } from "@/areas/account/kit";
import { call, ValidationError } from "@/areas/account/queries";
import { FactorEntry } from "@/areas/account/factor-entry";
import { ui, type FactorMethods, type Proof } from "@/areas/account/ui-api";
import { ApiError } from "@/api/client";
import { MOCK_API } from "@/mocks/browser";
import { Alert, AlertTitle } from "@/components/reui/alert";
import { Button } from "@/components/ui/button";

// Sign-in: password, then the two-factor step (a security key, an authenticator code, or a
// recovery code). The mock takes any password except "wrong", and any six digits except
// 000000; a recovery code and the mock security key also work for mira. A `return_to`
// inside this app, such as the consent or device page that sent the person here, is where
// they go once signed in.
type Step =
  | { kind: "password" }
  | { kind: "two-factor"; attempt: string; login: string; methods: FactorMethods }
  | { kind: "done"; login: string };

export const Route = createFileRoute("/login/")({
  validateSearch: (s: Record<string, unknown>): { return_to?: string } => ({
    return_to:
      typeof s.return_to === "string" &&
      s.return_to.startsWith("/") &&
      !s.return_to.startsWith("//")
        ? s.return_to
        : undefined,
  }),
  component: LoginPage,
});

function LoginPage() {
  const { return_to } = Route.useSearch();
  const [step, setStep] = useState<Step>({ kind: "password" });
  if (step.kind === "two-factor") {
    return (
      <TwoFactorStep
        attempt={step.attempt}
        login={step.login}
        methods={step.methods}
        onDone={(login) =>
          return_to ? window.location.assign(return_to) : setStep({ kind: "done", login })
        }
        onRestart={() => setStep({ kind: "password" })}
      />
    );
  }
  if (step.kind === "done") {
    return (
      <AuthCard
        icon={CheckmarkCircle02Icon}
        title={`Signed in as ${step.login}`}
        subtitle={MOCK_API ? "The mock keeps you signed in as mira either way." : undefined}
      >
        <div className="flex flex-col gap-2" data-testid="signed-in">
          <Button render={<a href={return_to ?? "/"} />}>Continue</Button>
        </div>
      </AuthCard>
    );
  }
  return <PasswordStep onNext={setStep} return_to={return_to} />;
}

function PasswordStep({ onNext, return_to }: { onNext: (s: Step) => void; return_to?: string }) {
  const [error, setError] = useState<string>();
  const signIn = useMutation({
    mutationFn: (v: { login: string; password: string }) =>
      call(ui.POST("/login/session", { body: v })),
  });
  const form = useForm({
    defaultValues: { login: "", password: "" },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const r = await signIn.mutateAsync({ login: value.login.trim(), password: value.password });
        if (r.two_factor) {
          onNext({
            kind: "two-factor",
            attempt: r.attempt,
            login: r.login,
            methods: r.methods ?? { totp: true, recovery: true, webauthn: null },
          });
        } else if (return_to) window.location.assign(return_to);
        else onNext({ kind: "done", login: r.login });
      } catch (e) {
        if (e instanceof ApiError && (e.status === 401 || e.status === 403)) setError(e.message);
        else failed("Signing in", e);
      }
    },
  });
  return (
    <AuthCard
      icon={Login01Icon}
      title="Sign in to Graftyard"
      subtitle={return_to ? "Sign in to continue to the page that sent you here." : undefined}
      footer={
        <div className="flex flex-col gap-1">
          <span>
            New to Graftyard?{" "}
            <Link to="/signup" className="text-primary hover:underline">
              Create an account
            </Link>
          </span>
          <span>
            Signing in on a device or the CLI?{" "}
            <Link to="/login/device" className="text-primary hover:underline">
              Enter a code
            </Link>
          </span>
        </div>
      }
    >
      {error && (
        <Alert variant="destructive" className="mb-3" data-testid="login-error">
          <AlertTitle>{error}</AlertTitle>
        </Alert>
      )}
      <form
        noValidate
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          void form.handleSubmit();
        }}
        data-testid="login-form"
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
        <form.Field
          name="password"
          validators={{ onSubmit: ({ value }) => (value ? undefined : "Enter your password") }}
        >
          {(field) => (
            <TextField
              field={field}
              label={
                <span className="flex w-full items-baseline justify-between">
                  Password
                  <Link
                    to="/login/reset"
                    className="text-primary text-xs font-normal hover:underline"
                  >
                    Forgot password?
                  </Link>
                </span>
              }
              type="password"
              autoComplete="current-password"
            />
          )}
        </form.Field>
        <form.Subscribe selector={(s) => s.isSubmitting}>
          {(submitting) => (
            <Button type="submit" disabled={submitting} className="w-full">
              {submitting ? "Signing in…" : "Sign in"}
            </Button>
          )}
        </form.Subscribe>
        {MOCK_API && (
          <p className="text-muted-foreground text-center text-xs">
            Mock: any password works except “wrong”.
          </p>
        )}
      </form>
    </AuthCard>
  );
}

function TwoFactorStep({
  attempt,
  login,
  methods,
  onDone,
  onRestart,
}: {
  attempt: string;
  login: string;
  methods: FactorMethods;
  onDone: (login: string) => void;
  onRestart: () => void;
}) {
  const [error, setError] = useState<string>();
  const verify = useMutation({
    mutationFn: (p: Proof) =>
      call(ui.POST("/login/two-factor", { body: { login, attempt, ...p } })),
    onSuccess: (r) => onDone(r.login),
    onError: (e) => {
      if (e instanceof ValidationError) setError(e.message);
      else failed("Verifying the code", e);
    },
  });
  return (
    <AuthCard
      icon={SmartPhone01Icon}
      title="Two-factor authentication"
      subtitle={`Signing in as ${login}`}
      footer={
        <button type="button" className="text-primary hover:underline" onClick={onRestart}>
          Use a different account
        </button>
      }
    >
      <div data-testid="two-factor-form">
        <FactorEntry
          methods={methods}
          pending={verify.isPending}
          error={error}
          onEdit={() => setError(undefined)}
          onProof={(p) => {
            setError(undefined);
            verify.mutate(p);
          }}
        />
        {MOCK_API && (
          <p className="text-muted-foreground mt-3 text-center text-xs">
            Mock: 000000 fails; any other six digits work.
          </p>
        )}
      </div>
    </AuthCard>
  );
}
