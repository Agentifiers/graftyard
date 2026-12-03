import { createFileRoute, Link } from "@tanstack/react-router";
import { queryOptions, useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { Confirm, failed } from "@/areas/account/kit";
import { call, ValidationError } from "@/areas/account/queries";
import { ui, type OrgTwoFactor } from "@/areas/account/ui-api";
import { SettingRow } from "@/areas/orgs/settings";
import { PageHeader, Panel } from "@/components/panel";
import { Region } from "@/components/region";
import { Alert, AlertDescription, AlertTitle } from "@/components/reui/alert";
import { Switch } from "@/components/ui/switch";

// An org's two-factor requirement, as GHES's "Authentication security" page: only an owner
// who has two-factor authentication turns it on. Members without a factor stay members but
// are refused the org's private repositories until they add one; outside collaborators
// without one are removed when it turns on (`decisions/OPEN-QUESTIONS.md`, F220 to F222).
const twoFactorQuery = (org: string) =>
  queryOptions({
    queryKey: ["_t", "ui", "orgs", org, "two-factor"],
    queryFn: ({ signal }) =>
      call(ui.GET("/orgs/{org}/two-factor", { params: { path: { org } }, signal })),
  });

export const Route = createFileRoute("/orgs/$org/settings/authentication-security")({
  loader: ({ context: { queryClient }, params }) =>
    void queryClient.prefetchQuery(twoFactorQuery(params.org)),
  component: () => {
    const { org } = Route.useParams();
    return (
      <div className="flex flex-col gap-4">
        <PageHeader
          title="Authentication security"
          description="What everyone with access to this organization's repositories must use to sign in."
        />
        <Region name="two-factor requirement" rows={3}>
          <Requirement org={org} />
        </Region>
      </div>
    );
  },
});

function Requirement({ org }: { org: string }) {
  const client = useQueryClient();
  const { data } = useSuspenseQuery(twoFactorQuery(org));
  const save = useMutation({
    mutationFn: (required: boolean) =>
      call(ui.PUT("/orgs/{org}/two-factor", { params: { path: { org } }, body: { required } })),
    onSuccess: (r: OrgTwoFactor) => {
      client.setQueryData<OrgTwoFactor>(twoFactorQuery(org).queryKey, (old) => ({ ...old, ...r }));
      const removed = r.removed_collaborators?.length ?? 0;
      toast.success(
        r.required
          ? `Two-factor authentication is required${removed ? `; ${removed} outside collaborator${removed === 1 ? "" : "s"} removed` : ""}`
          : "Two-factor authentication is no longer required",
      );
    },
    onError: (e) =>
      e instanceof ValidationError ? toast.error(e.message) : failed("Saving the requirement", e),
  });
  const without = data.members_without ?? [];
  const control = data.required ? (
    <Confirm
      trigger={<Switch aria-label="Require two-factor authentication" checked />}
      title="Stop requiring two-factor authentication?"
      description="Members and collaborators without a second factor regain access to the organization's repositories."
      action="Stop requiring"
      onConfirm={() => save.mutate(false)}
    />
  ) : (
    <Confirm
      trigger={
        <Switch
          aria-label="Require two-factor authentication"
          checked={false}
          disabled={!data.viewer_has_two_factor}
        />
      }
      title="Require two-factor authentication?"
      description={
        without.length
          ? `Outside collaborators without it are removed from this organization's repositories, and ${without.length} member${without.length === 1 ? "" : "s"} without it lose access until they add a factor.`
          : "Outside collaborators without it are removed from this organization's repositories."
      }
      action="Require"
      destructive={false}
      onConfirm={() => save.mutate(true)}
    />
  );
  return (
    <div className="flex flex-col gap-4" data-testid="org-two-factor" data-required={data.required}>
      {!data.viewer_has_two_factor && !data.required && (
        <Alert variant="warning" data-testid="owner-needs-two-factor">
          <AlertTitle>Turn on two-factor authentication for your own account first</AlertTitle>
          <AlertDescription>
            Only an owner who uses it can require it.{" "}
            <Link to="/settings/security" className="text-primary hover:underline">
              Set it up in your security settings
            </Link>
            .
          </AlertDescription>
        </Alert>
      )}
      <Panel title="Two-factor authentication" flush>
        <SettingRow
          title="Require two-factor authentication for everyone in this organization"
          description="Members, outside collaborators, and anyone with access to its repositories."
          control={control}
        >
          {without.length > 0 && (
            <p className="text-muted-foreground text-xs" data-testid="members-without">
              {data.required ? "Refused access until they add a factor" : "Would lose access"}:{" "}
              {without.join(", ")}
            </p>
          )}
        </SettingRow>
      </Panel>
    </div>
  );
}
