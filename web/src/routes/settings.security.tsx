import { useMemo, useState } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useDebouncedValue } from "@tanstack/react-pacer";
import { createColumnHelper, useTable } from "@tanstack/react-table";
import { toast } from "sonner";
import { HugeiconsIcon } from "@hugeicons/react";
import {
  CommandLineIcon,
  ComputerIcon,
  Download04Icon,
  Logout02Icon,
  Search01Icon,
  SecurityCheckIcon,
  SmartPhone01Icon,
  UsbMemory01Icon,
} from "@hugeicons/core-free-icons";
import { REGEXP_ONLY_DIGITS } from "input-otp";
import { userQuery } from "@/areas/core/queries";
import {
  Confirm,
  CopyButton,
  download,
  failed,
  formatDate,
  Section,
  useOptimistic,
} from "@/areas/account/kit";
import {
  call,
  securityLogQuery,
  securityQuery,
  sessionsQuery,
  ValidationError,
} from "@/areas/account/queries";
import { FactorEntry } from "@/areas/account/factor-entry";
import {
  ui,
  type FactorChange,
  type Proof,
  type Security,
  type SecurityEvent,
  type Session,
} from "@/areas/account/ui-api";
import { createKey, webauthnAvailable } from "@/areas/account/webauthn";
import { MOCK_API } from "@/mocks/browser";
import { Ago } from "@/components/github";
import { PageHeader, Panel } from "@/components/panel";
import { Region } from "@/components/region";
import { Alert, AlertDescription, AlertTitle } from "@/components/reui/alert";
import { Badge } from "@/components/reui/badge";
import { DataGrid, dataGridFeatures } from "@/components/reui/data-grid/data-grid";
import { DataGridPagination } from "@/components/reui/data-grid/data-grid-pagination";
import { DataGridTable } from "@/components/reui/data-grid/data-grid-table";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  InputOTP,
  InputOTPGroup,
  InputOTPSeparator,
  InputOTPSlot,
} from "@/components/ui/input-otp";

export const Route = createFileRoute("/settings/security")({
  validateSearch: (s: Record<string, unknown>): { q?: string } => ({
    q: typeof s.q === "string" && s.q ? s.q : undefined,
  }),
  loader: ({ context: { queryClient } }) => {
    void queryClient.prefetchQuery(securityQuery());
    void queryClient.prefetchQuery(sessionsQuery());
  },
  component: SecurityPage,
});

function SecurityPage() {
  return (
    <div className="flex flex-col gap-8">
      <PageHeader
        title="Sessions and security"
        description="Two-factor authentication, where you are signed in, and what happened on your account."
      />
      <Region name="two-factor authentication" rows={4}>
        <TwoFactor />
      </Region>
      <Section title="Sessions" description="Every browser and device signed in to your account.">
        <Region name="sessions" rows={3}>
          <Sessions />
        </Region>
      </Section>
      <SecurityLog />
    </div>
  );
}

// A change to an account with a second factor spends a current one first (a stolen session
// alone changes nothing), so each such change opens this step-up dialog.
type StepUp = { title: string; run: (proof: Proof) => Promise<FactorChange> };

function TwoFactor() {
  const queryClient = useQueryClient();
  const { data: security } = useSuspenseQuery(securityQuery());
  const [setup, setSetup] = useState<{ secret: string; otpauth_uri: string }>();
  const [codes, setCodes] = useState<string[]>();
  const [code, setCode] = useState("");
  const [codeError, setCodeError] = useState<string>();
  const [stepUp, setStepUp] = useState<StepUp & { error?: string; pending?: boolean }>();
  const tfa = security.two_factor;

  const applied = (r: FactorChange, message: string) => {
    queryClient.setQueryData<Security>(securityQuery().queryKey, r.security);
    void queryClient.invalidateQueries({ queryKey: userQuery().queryKey });
    if (r.recovery_codes) setCodes(r.recovery_codes);
    toast.success(message);
  };
  // Runs `change` now on an account without a factor, else after the step-up.
  const guarded = (
    title: string,
    change: (proof?: Proof) => Promise<FactorChange>,
    done: string,
  ) => {
    if (!tfa.enabled) return change().then((r) => applied(r, done));
    setStepUp({ title, run: (p) => change(p).then((r) => (applied(r, done), r)) });
    return Promise.resolve();
  };
  const step = async (p: Proof) => {
    if (!stepUp) return;
    setStepUp({ ...stepUp, pending: true, error: undefined });
    try {
      await stepUp.run(p);
      setStepUp(undefined);
    } catch (e) {
      if (e instanceof ValidationError) setStepUp({ ...stepUp, pending: false, error: e.message });
      else {
        setStepUp(undefined);
        failed(stepUp.title, e);
      }
    }
  };

  const begin = useMutation({
    mutationFn: () => call(ui.POST("/settings/security/two-factor/setup")),
    onError: (e) => failed("Starting two-factor setup", e),
    onSuccess: setSetup,
  });
  const enable = (c: string) => {
    if (!setup) return;
    const body = (proof?: Proof) => ({ secret: setup.secret, code: c, ...(proof && { proof }) });
    void guarded(
      "Confirm adding an authenticator app",
      (proof) => call(ui.POST("/settings/security/two-factor", { body: body(proof) })),
      "Authenticator app added",
    )
      .then(() => {
        setSetup(undefined);
        setCode("");
      })
      .catch((e) => {
        if (e instanceof ValidationError) setCodeError(e.message);
        else failed("Adding the authenticator app", e);
      });
  };
  const addKey = useMutation({
    mutationFn: async () => {
      const o = await call(ui.POST("/settings/security/webauthn/options"));
      const k = await createKey(o);
      const name = `Security key ${tfa.keys.length + 1}`;
      return guarded(
        "Confirm adding a security key",
        (proof) =>
          call(
            ui.POST("/settings/security/webauthn", {
              body: { name, ...k, ...(proof && { proof }) },
            }),
          ),
        "Security key added",
      );
    },
    onError: (e) => failed("Adding a security key", e),
  });
  const removeApp = () =>
    void guarded(
      "Confirm removing the authenticator app",
      (proof) => call(ui.DELETE("/settings/security/two-factor", { body: { proof: proof! } })),
      "Authenticator app removed",
    );
  const removeKey = (id: number, name: string) =>
    void guarded(
      `Confirm removing ${name}`,
      (proof) =>
        call(
          ui.DELETE("/settings/security/keys/{id}", {
            params: { path: { id } },
            body: { proof: proof! },
          }),
        ),
      "Security key removed",
    );
  const regenerate = () =>
    void guarded(
      "Confirm new recovery codes",
      (proof) => call(ui.POST("/settings/security/recovery-codes", { body: { proof: proof! } })),
      "New recovery codes generated",
    );

  return (
    <Section
      title="Two-factor authentication"
      description="A second step at sign-in: an authenticator app, a security key, or a recovery code."
    >
      <div className="flex flex-col gap-3" data-testid="two-factor" data-enabled={tfa.enabled}>
        {!tfa.enabled && (
          <Alert variant="warning" data-testid="two-factor-off">
            <AlertTitle>Two-factor authentication is off</AlertTitle>
            <AlertDescription>
              Anyone with your password can sign in. Organizations that require two-factor
              authentication refuse your access until you add a factor.
            </AlertDescription>
          </Alert>
        )}
        <Panel flush>
          <ul className="divide-y">
            <li className="flex flex-wrap items-center gap-3 px-4 py-3" data-factor="app">
              <HugeiconsIcon icon={SmartPhone01Icon} strokeWidth={2} className="size-5" />
              <div className="min-w-0 flex-1 text-sm">
                <p className="flex items-center gap-2 font-medium">
                  Authenticator app
                  {tfa.totp ? (
                    <Badge variant="success-light">Configured</Badge>
                  ) : (
                    <Badge variant="outline">Not set up</Badge>
                  )}
                </p>
                <p className="text-muted-foreground text-xs">
                  Codes from an app such as 1Password, Authy, or Google Authenticator.
                </p>
              </div>
              {tfa.totp ? (
                <Button size="sm" variant="outline" onClick={removeApp}>
                  Remove
                </Button>
              ) : (
                !setup && (
                  <Button size="sm" onClick={() => begin.mutate()} disabled={begin.isPending}>
                    Set up
                  </Button>
                )
              )}
            </li>
            <li className="flex flex-col gap-2 px-4 py-3" data-factor="keys">
              <div className="flex flex-wrap items-center gap-3">
                <HugeiconsIcon icon={UsbMemory01Icon} strokeWidth={2} className="size-5" />
                <div className="min-w-0 flex-1 text-sm">
                  <p className="flex items-center gap-2 font-medium">
                    Security keys
                    {tfa.keys.length > 0 && (
                      <Badge variant="success-light">{tfa.keys.length} registered</Badge>
                    )}
                  </p>
                  <p className="text-muted-foreground text-xs">
                    A hardware key or a passkey on this device, through WebAuthn.
                  </p>
                </div>
                <Button
                  size="sm"
                  variant={tfa.enabled ? "outline" : "default"}
                  onClick={() => addKey.mutate()}
                  disabled={addKey.isPending || !webauthnAvailable()}
                >
                  {addKey.isPending ? "Touch your key…" : "Add a key"}
                </Button>
              </div>
              {tfa.keys.length > 0 && (
                <ul className="flex flex-col gap-1 pl-8" data-testid="security-keys">
                  {tfa.keys.map((k) => (
                    <li key={k.id} className="flex items-center gap-2 text-sm">
                      <span className="min-w-0 flex-1">
                        {k.name}{" "}
                        <span className="text-muted-foreground text-xs">
                          added {formatDate(k.added_at)}
                        </span>
                      </span>
                      <Button size="xs" variant="ghost" onClick={() => removeKey(k.id, k.name)}>
                        Remove
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </li>
            <li className="flex flex-wrap items-center gap-3 px-4 py-3" data-factor="recovery">
              <HugeiconsIcon icon={SecurityCheckIcon} strokeWidth={2} className="size-5" />
              <div className="min-w-0 flex-1 text-sm">
                <p className="flex items-center gap-2 font-medium">
                  Recovery codes
                  {tfa.enabled &&
                    (tfa.recovery_codes_left > 3 ? (
                      <Badge variant="outline">{tfa.recovery_codes_left} left</Badge>
                    ) : (
                      <Badge variant="warning-light">{tfa.recovery_codes_left} left</Badge>
                    ))}
                </p>
                <p className="text-muted-foreground text-xs">
                  {tfa.enabled
                    ? `Generated ${formatDate(tfa.recovery_codes_generated_at)}. Each signs you in once if you lose your other factors.`
                    : "You get 16 when you add your first factor."}
                </p>
              </div>
              {tfa.enabled && (
                <Button size="sm" variant="outline" onClick={regenerate}>
                  Generate new codes
                </Button>
              )}
            </li>
          </ul>
        </Panel>

        {setup && (
          <Panel title="Set up an authenticator app">
            <div className="flex flex-col gap-3 text-sm" data-testid="two-factor-setup">
              <p>
                Add this setup key to your authenticator app, then enter the six-digit code it
                shows.
              </p>
              <div className="flex flex-wrap items-center gap-2">
                <code
                  className="bg-muted rounded-sm border px-2 py-1 font-mono text-xs tracking-widest"
                  data-testid="totp-secret"
                >
                  {setup.secret.match(/.{1,4}/g)?.join(" ")}
                </code>
                <CopyButton value={setup.secret} label="Copy key" />
              </div>
              <p className="text-muted-foreground text-xs break-all">{setup.otpauth_uri}</p>
              <form
                noValidate
                className="flex flex-col gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  if (code.length === 6) enable(code);
                }}
              >
                <label className="text-sm font-medium" htmlFor="totp">
                  Verify the code from the app
                </label>
                <InputOTP
                  id="totp"
                  maxLength={6}
                  pattern={REGEXP_ONLY_DIGITS}
                  value={code}
                  onChange={(v) => {
                    setCode(v);
                    setCodeError(undefined);
                  }}
                  aria-invalid={codeError ? true : undefined}
                >
                  <InputOTPGroup>
                    {[0, 1, 2].map((i) => (
                      <InputOTPSlot key={i} index={i} aria-invalid={codeError ? true : undefined} />
                    ))}
                  </InputOTPGroup>
                  <InputOTPSeparator />
                  <InputOTPGroup>
                    {[3, 4, 5].map((i) => (
                      <InputOTPSlot key={i} index={i} aria-invalid={codeError ? true : undefined} />
                    ))}
                  </InputOTPGroup>
                </InputOTP>
                {codeError && (
                  <p className="text-destructive text-xs" role="alert">
                    {codeError}
                  </p>
                )}
                {MOCK_API && (
                  <p className="text-muted-foreground text-xs">
                    In this mock any six digits work except 000000.
                  </p>
                )}
                <div className="flex gap-2">
                  <Button type="submit" size="sm" disabled={code.length !== 6}>
                    Verify and add
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    onClick={() => setSetup(undefined)}
                  >
                    Cancel
                  </Button>
                </div>
              </form>
            </div>
          </Panel>
        )}

        {codes && <RecoveryCodes codes={codes} onDone={() => setCodes(undefined)} />}
      </div>
      <Dialog open={Boolean(stepUp)} onOpenChange={(open) => !open && setStepUp(undefined)}>
        <DialogContent className="rounded-sm sm:max-w-sm" data-testid="step-up">
          <DialogHeader>
            <DialogTitle>{stepUp?.title}</DialogTitle>
            <DialogDescription>
              Confirm it is you with one of your current factors.
            </DialogDescription>
          </DialogHeader>
          {stepUp && (
            <FactorEntry
              methods={tfa.methods}
              pending={Boolean(stepUp.pending)}
              error={stepUp.error}
              submitLabel="Confirm"
              onEdit={() => stepUp.error && setStepUp({ ...stepUp, error: undefined })}
              onProof={(p) => void step(p)}
            />
          )}
        </DialogContent>
      </Dialog>
    </Section>
  );
}

function RecoveryCodes({ codes, onDone }: { codes: string[]; onDone: () => void }) {
  const text = codes.join("\n");
  return (
    <Alert variant="warning" data-testid="recovery-codes">
      <AlertTitle>Save your recovery codes</AlertTitle>
      <AlertDescription className="flex flex-col gap-2">
        <span>
          Each code signs you in once if you lose your other factors. They are shown only now; any
          older codes no longer work.
        </span>
        <ol className="bg-background text-foreground grid grid-cols-2 gap-x-6 gap-y-0.5 border p-3 font-mono text-xs sm:grid-cols-4">
          {codes.map((c) => (
            <li key={c}>{c}</li>
          ))}
        </ol>
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            variant="outline"
            onClick={() => download("graftyard-recovery-codes.txt", `${text}\n`, "text/plain")}
          >
            <HugeiconsIcon icon={Download04Icon} strokeWidth={2} data-icon="inline-start" />
            Download
          </Button>
          <CopyButton value={text} />
          <Button size="sm" variant="ghost" onClick={onDone}>
            I have saved them
          </Button>
        </div>
      </AlertDescription>
    </Alert>
  );
}

const DEVICE_ICON = { web: ComputerIcon, mobile: SmartPhone01Icon, cli: CommandLineIcon };

function Sessions() {
  const { data } = useSuspenseQuery(sessionsQuery());
  const revoke = useOptimistic<Session[], string, void>({
    queryKey: sessionsQuery().queryKey,
    what: "Revoking the session",
    mutationFn: (id) => call(ui.DELETE("/settings/sessions/{id}", { params: { path: { id } } })),
    apply: (old, id) => old.filter((s) => s.id !== id),
    onSuccess: () => toast.success("Session revoked. That device is signed out."),
  });
  return (
    <Panel flush>
      <ul className="divide-y" data-testid="sessions">
        {data.map((s) => (
          <li
            key={s.id}
            className="flex flex-wrap items-center gap-3 px-4 py-2.5"
            data-session={s.device}
          >
            <HugeiconsIcon
              icon={DEVICE_ICON[s.kind]}
              strokeWidth={2}
              className="text-muted-foreground size-5"
            />
            <div className="min-w-0 flex-1 text-sm">
              <p className="flex items-center gap-2 font-medium">
                {s.device}
                {s.current && <Badge variant="success-light">This session</Badge>}
              </p>
              <p className="text-muted-foreground text-xs">
                {[s.location, s.ip].filter(Boolean).map((x) => `${x} · `)}
                Signed in {formatDate(s.signed_in_at)}
                {s.last_active_at && (
                  <>
                    {" "}
                    · Last active <Ago at={s.last_active_at} />
                  </>
                )}
              </p>
            </div>
            {!s.current && (
              <Confirm
                trigger={
                  <Button size="sm" variant="outline">
                    <HugeiconsIcon icon={Logout02Icon} strokeWidth={2} data-icon="inline-start" />
                    Revoke
                  </Button>
                }
                title={`Sign out ${s.device}?`}
                description="That browser or device has to sign in again."
                action="Revoke session"
                onConfirm={() => revoke.mutate(s.id)}
              />
            )}
          </li>
        ))}
      </ul>
    </Panel>
  );
}

const ACTIONS = [
  "",
  "user.login",
  "user.failed_login",
  "personal_access_token",
  "public_key",
  "oauth_authorization",
  "integration",
  "user.two_factor",
];

function SecurityLog() {
  const { q = "" } = Route.useSearch();
  const navigate = Route.useNavigate();
  const [text, setText] = useState(q);
  // The URL (and so the query) follows the box a moment after typing stops.
  const [debounced] = useDebouncedValue(text, { wait: 300 });
  if (debounced !== q) void navigate({ search: { q: debounced || undefined }, replace: true });

  return (
    <Section
      title="Security log"
      description="Events on your account in the last 90 days, newest first."
    >
      <div className="flex flex-wrap items-center gap-2">
        <label className="relative w-full max-w-sm">
          <HugeiconsIcon
            icon={Search01Icon}
            strokeWidth={2}
            className="text-muted-foreground absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2"
          />
          <Input
            type="search"
            className="pl-8"
            placeholder="Filter, such as action:user.login or Porto"
            aria-label="Filter the security log"
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
        </label>
        <div className="flex flex-wrap gap-1">
          {ACTIONS.slice(1).map((a) => (
            <Button
              key={a}
              size="xs"
              variant={text === `action:${a}` ? "secondary" : "ghost"}
              onClick={() => setText(text === `action:${a}` ? "" : `action:${a}`)}
            >
              {a}
            </Button>
          ))}
        </div>
      </div>
      <Region name="security log" rows={6}>
        <LogGrid q={q} />
      </Region>
    </Section>
  );
}

const col = createColumnHelper<typeof dataGridFeatures, SecurityEvent>();

function LogGrid({ q }: { q: string }) {
  const { data } = useSuspenseQuery(securityLogQuery(q));
  const columns = useMemo(
    () =>
      col.columns([
        col.accessor("action", {
          header: "Action",
          size: 220,
          cell: (c) => <code className="font-mono text-xs">{c.getValue()}</code>,
        }),
        col.accessor("detail", {
          header: "Detail",
          size: 340,
          cell: (c) => <span className="text-sm">{c.getValue()}</span>,
        }),
        col.accessor("location", {
          header: "Where",
          size: 200,
          cell: (c) => (
            <span className="text-muted-foreground text-xs">
              {c.getValue()} · {c.row.original.ip}
            </span>
          ),
        }),
        col.accessor("created_at", {
          header: "When",
          size: 120,
          cell: (c) => (
            <span className="text-muted-foreground text-xs">
              <Ago at={c.getValue()} />
            </span>
          ),
        }),
      ]),
    [],
  );
  const table = useTable({
    features: dataGridFeatures,
    columns,
    data,
    getRowId: (r) => String(r.id),
    initialState: { pagination: { pageIndex: 0, pageSize: 10 } },
  });
  return (
    <div className="flex flex-col gap-2" data-testid="security-log" data-count={data.length}>
      <DataGrid
        table={table}
        recordCount={data.length}
        emptyMessage="No events match."
        tableLayout={{ dense: true }}
      >
        <div className="border">
          <DataGridTable />
        </div>
        <DataGridPagination sizes={[10, 25, 50]} />
      </DataGrid>
    </div>
  );
}
