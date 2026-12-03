import { useEffect, type ReactNode } from "react";
import { Login01Icon } from "@hugeicons/core-free-icons";
import { ApiError } from "@/api/client";
import { Button } from "@/components/ui/button";
import { HugeiconsIcon } from "@hugeicons/react";
import type { IconSvgElement } from "@hugeicons/react";

// The narrow centred card the sign-in, device, and consent pages share.
export function AuthCard({
  icon,
  title,
  subtitle,
  children,
  footer,
}: {
  icon: IconSvgElement;
  title: ReactNode;
  subtitle?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
}) {
  return (
    <main className="mx-auto flex w-full max-w-sm flex-col items-center gap-4 px-4 py-10">
      <HugeiconsIcon icon={icon} strokeWidth={1.5} className="text-muted-foreground size-10" />
      <div className="text-center">
        <h1 className="text-xl font-semibold">{title}</h1>
        {subtitle && <p className="text-muted-foreground mt-1 text-sm">{subtitle}</p>}
      </div>
      <div className="bg-card w-full rounded-sm border p-4">{children}</div>
      {footer && (
        <div className="text-muted-foreground w-full border p-3 text-center text-sm">{footer}</div>
      )}
    </main>
  );
}

/** Whether `e` says the viewer is not signed in. */
export const signedOut = (e: unknown) => e instanceof ApiError && e.status === 401;

/** This page's address, for `/login?return_to=` to bring the person back to. */
export const here = () =>
  typeof window === "undefined" ? "/" : window.location.pathname + window.location.search;

// The OAuth pages sign the person in first, as GitHub does: straight to the sign-in page,
// which returns them here with every query parameter the app sent. The card shows only
// for the moment before the browser leaves.
export function SignInFirst({ what }: { what: string }) {
  const to = `/login?return_to=${encodeURIComponent(here())}`;
  useEffect(() => window.location.replace(to), [to]);
  return (
    <AuthCard icon={Login01Icon} title="Sign in to continue" subtitle={`Sign in to ${what}.`}>
      <div className="flex flex-col gap-3 text-sm" data-testid="sign-in-first">
        <p>You will come back to this page once you are signed in.</p>
        <Button render={<a href={to} />}>Sign in</Button>
      </div>
    </AuthCard>
  );
}
