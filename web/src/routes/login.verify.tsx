import { useEffect, useRef } from "react";
import { createFileRoute, Link } from "@tanstack/react-router";
import { useMutation } from "@tanstack/react-query";
import {
  Alert02Icon,
  CheckmarkCircle02Icon,
  MailValidation01Icon,
} from "@hugeicons/core-free-icons";
import { AuthCard } from "@/areas/account/auth-shell";
import { call } from "@/areas/account/queries";
import { ui } from "@/areas/account/ui-api";
import { ApiError } from "@/api/client";
import { Button } from "@/components/ui/button";

// The link a verify email carries (M7-WP9): confirms the address once. A spent or lapsed
// link is 410. The mock's code is "verify-me".
type Search = { account?: string; code?: string };

export const Route = createFileRoute("/login/verify")({
  validateSearch: (s: Record<string, unknown>): Search => ({
    account:
      typeof s.account === "string" || typeof s.account === "number"
        ? String(s.account)
        : undefined,
    code: typeof s.code === "string" ? s.code : undefined,
  }),
  component: VerifyPage,
});

function VerifyPage() {
  const { account, code } = Route.useSearch();
  const verify = useMutation({
    mutationFn: () =>
      call(ui.POST("/login/verify", { body: { account: account ?? "", code: code ?? "" } })),
  });
  const { mutate } = verify;
  // Once per page: the code works once, so a second POST (StrictMode's double effect) would
  // answer 410 for a link that just worked.
  const sent = useRef(false);
  useEffect(() => {
    if (sent.current) return;
    sent.current = true;
    mutate();
  }, [mutate]);

  if (verify.isSuccess) {
    return (
      <AuthCard
        icon={CheckmarkCircle02Icon}
        title="Email confirmed"
        subtitle={
          <>
            <span className="text-foreground font-medium">{verify.data.email}</span> is verified for{" "}
            {verify.data.login}.
          </>
        }
      >
        <div className="flex flex-col gap-2" data-testid="verified">
          <Button render={<Link to="/login" />}>Sign in</Button>
        </div>
      </AuthCard>
    );
  }
  if (verify.isError) {
    const gone = verify.error instanceof ApiError && verify.error.status === 410;
    return (
      <AuthCard
        icon={Alert02Icon}
        title={gone ? "This link has expired" : "Could not confirm your email"}
        subtitle={gone ? "A link works once and lasts 24 hours." : verify.error.message}
      >
        <div className="flex flex-col gap-2" data-testid="verify-failed">
          {gone ? (
            <Button render={<Link to="/settings/emails" />}>Send a new link</Button>
          ) : (
            <Button onClick={() => mutate()}>Try again</Button>
          )}
        </div>
      </AuthCard>
    );
  }
  return (
    <AuthCard icon={MailValidation01Icon} title="Confirming your email…">
      <p className="text-muted-foreground text-sm">One moment.</p>
    </AuthCard>
  );
}
