import { useState } from "react";
import { HugeiconsIcon } from "@hugeicons/react";
import { UsbMemory01Icon } from "@hugeicons/core-free-icons";
import { REGEXP_ONLY_DIGITS } from "input-otp";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { InputOTP, InputOTPGroup, InputOTPSlot } from "@/components/ui/input-otp";
import type { FactorMethods, Proof } from "./ui-api";
import { assertKey, webauthnAvailable } from "./webauthn";

type Mode = "key" | "app" | "recovery";

// One second factor, entered: a security key, an authenticator code, or a recovery code,
// as `methods` allows. The sign-in step and every change that needs a current factor use
// it. `onProof` gets what the person gave; `error` is the server's refusal of the last one.
export function FactorEntry({
  methods,
  onProof,
  pending,
  error,
  submitLabel = "Verify",
  onEdit,
}: {
  methods: FactorMethods;
  onProof: (p: Proof) => void;
  pending: boolean;
  error?: string;
  submitLabel?: string;
  onEdit?: () => void;
}) {
  const first: Mode =
    methods.webauthn && webauthnAvailable() ? "key" : methods.totp ? "app" : "recovery";
  const [mode, setMode] = useState<Mode>(first);
  const [code, setCode] = useState("");
  const [keyError, setKeyError] = useState<string>();
  const shown = keyError ?? error;
  const useKey = async () => {
    setKeyError(undefined);
    onEdit?.();
    try {
      onProof({ webauthn: await assertKey(methods.webauthn!) });
    } catch {
      setKeyError("The security key did not answer. Try again, or use another method.");
    }
  };
  const switchTo = (m: Mode) => {
    setMode(m);
    setCode("");
    setKeyError(undefined);
    onEdit?.();
  };
  const others = (
    [
      ["key", "Use a security key", Boolean(methods.webauthn && webauthnAvailable())],
      ["app", "Use your authenticator app", methods.totp],
      ["recovery", "Use a recovery code", methods.recovery],
    ] as const
  ).filter(([m, , ok]) => ok && m !== mode);
  return (
    <form
      noValidate
      className="flex flex-col items-center gap-3"
      onSubmit={(e) => {
        e.preventDefault();
        if (mode === "key") void useKey();
        else if (code) onProof({ code: code.trim() });
      }}
      data-testid="factor-entry"
      data-mode={mode}
    >
      {mode === "key" && (
        <div className="flex flex-col items-center gap-2 text-center text-sm">
          <HugeiconsIcon icon={UsbMemory01Icon} strokeWidth={1.5} className="size-8" />
          <p>Insert your security key, then touch it when it blinks.</p>
        </div>
      )}
      {mode === "app" && (
        <>
          <label htmlFor="otp" className="self-start text-sm font-medium">
            Authentication code
          </label>
          <InputOTP
            id="otp"
            maxLength={6}
            pattern={REGEXP_ONLY_DIGITS}
            value={code}
            autoFocus
            onChange={(v) => {
              setCode(v);
              onEdit?.();
            }}
            onComplete={(v: string) => onProof({ code: v })}
            aria-invalid={shown ? true : undefined}
          >
            <InputOTPGroup>
              {[0, 1, 2, 3, 4, 5].map((i) => (
                <InputOTPSlot
                  key={i}
                  index={i}
                  className="size-10 text-base"
                  aria-invalid={shown ? true : undefined}
                />
              ))}
            </InputOTPGroup>
          </InputOTP>
          <p className="text-muted-foreground text-xs">Open your authenticator app for the code.</p>
        </>
      )}
      {mode === "recovery" && (
        <>
          <label htmlFor="recovery" className="self-start text-sm font-medium">
            Recovery code
          </label>
          <Input
            id="recovery"
            value={code}
            autoFocus
            onChange={(e) => {
              setCode(e.target.value);
              onEdit?.();
            }}
            placeholder="xxxxx-xxxxx"
            autoComplete="one-time-code"
          />
          <p className="text-muted-foreground self-start text-xs">Each recovery code works once.</p>
        </>
      )}
      {shown && (
        <p className="text-destructive text-sm" role="alert" data-testid="otp-error">
          {shown}
        </p>
      )}
      <Button
        type="submit"
        className="w-full"
        disabled={
          pending || (mode === "app" && code.length !== 6) || (mode === "recovery" && !code)
        }
      >
        {pending ? "Verifying…" : mode === "key" ? "Use security key" : submitLabel}
      </Button>
      {others.length > 0 && (
        <div className="flex flex-col items-center gap-1">
          {others.map(([m, label]) => (
            <button
              key={m}
              type="button"
              className="text-primary text-xs hover:underline"
              onClick={() => switchTo(m)}
            >
              {label}
            </button>
          ))}
        </div>
      )}
    </form>
  );
}
