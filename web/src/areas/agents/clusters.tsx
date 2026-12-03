import { useState } from "react";
import { Link } from "@tanstack/react-router";
import { useQueries, useSuspenseQuery } from "@tanstack/react-query";
import { HugeiconsIcon } from "@hugeicons/react";
import { GitCompareIcon } from "@hugeicons/core-free-icons";
import { BranchName, CHECK_LOOK, StateIconOf } from "@/areas/pulls/bits";
import { pullFilesQuery, pullsQuery, pullSummariesQuery } from "@/areas/pulls/queries";
import { LabelBadge, pullState, StateIcon } from "@/components/github";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { VerdictBadge } from "./activity";
import type { Verdict } from "./api";
import { agentPullQuery } from "./queries";

type Repo = { owner: string; repo: string };

// design/AGENT-LAYER.md, journey A5 step 5: the agents page shows clusters, verdicts, CI
// state, and a two-PR compare, so a maintainer picks one. A cluster is the PRs that carry
// graftyard-insights' `overlap:<n>` label, which names it by its lowest PR number; a closed
// PR keeps its label. Verdicts come from each PR's `graftyard_overlaps`, which the edge
// reads from that ref's InsightVerdict row and nothing else.

const OVERLAP = "overlap:";
const RANK: Record<Verdict, number> = { conflict: 3, path_overlap: 2, stale: 1, clean: 0 };

export function ClustersPanel(r: Repo) {
  const { data: pulls } = useSuspenseQuery(pullsQuery(r));
  const { data: summaries } = useSuspenseQuery(pullSummariesQuery(r));
  const clusters = new Map<number, typeof pulls>();
  for (const pr of pulls) {
    const name = pr.labels.find((l) => l.name.startsWith(OVERLAP))?.name;
    const n = name ? Number(name.slice(OVERLAP.length)) : NaN;
    if (Number.isInteger(n)) clusters.set(n, [...(clusters.get(n) ?? []), pr]);
  }
  // Clusters with an open PR first, each lowest number first.
  const ordered = [...clusters.entries()].sort(
    ([a, x], [b, y]) =>
      Number(y.some((p) => p.state === "open")) - Number(x.some((p) => p.state === "open")) ||
      a - b,
  );
  const members = ordered.flatMap(([, prs]) => prs);
  const fields = useQueries({
    queries: members.map((pr) => agentPullQuery({ ...r, number: pr.number })),
  });
  const verdictOf = new Map(
    members.map((pr, i) => {
      const w = fields[i].data?.graftyard_overlaps?.with ?? [];
      const worst = w.reduce<Verdict | null>(
        (v, o) => (v === null || RANK[o.verdict] > RANK[v] ? o.verdict : v),
        null,
      );
      return [pr.number, { worst, with: w }] as const;
    }),
  );
  const checksOf = new Map(summaries.map((s) => [s.number, s.checks]));
  const [picked, setPicked] = useState<number[]>([]);
  const toggle = (n: number) =>
    setPicked((p) => (p.includes(n) ? p.filter((x) => x !== n) : [...p, n].slice(-2)));

  if (ordered.length === 0)
    return (
      <p className="text-muted-foreground px-4 py-8 text-center text-sm" data-clusters-empty>
        No overlapping pull requests. graftyard-insights labels each cluster{" "}
        <code className="font-mono">overlap:&lt;n&gt;</code> when two agent refs touch the same
        paths.
      </p>
    );

  return (
    <div className="flex flex-col" data-testid="clusters">
      {ordered.map(([n, prs]) => (
        <section key={n} className="border-b last:border-b-0" data-cluster={n}>
          <h3 className="bg-muted/40 flex items-center gap-2 px-4 py-1.5 text-xs font-medium">
            <LabelBadge label={{ name: `${OVERLAP}${n}`, color: "f9d0c4" }} />
            <span className="text-muted-foreground">
              {prs.length} pull request{prs.length === 1 ? "" : "s"},{" "}
              {prs.filter((p) => p.state === "open").length} open
            </span>
          </h3>
          <ul className="divide-y">
            {prs.map((pr) => {
              const v = verdictOf.get(pr.number);
              const checks = checksOf.get(pr.number);
              const look = checks ? CHECK_LOOK[checks.state] : undefined;
              const agent = pr.labels.find((l) => l.name.startsWith("agent:"));
              return (
                <li
                  key={pr.number}
                  className="flex items-start gap-3 px-4 py-2"
                  data-cluster-pr={pr.number}
                >
                  <Checkbox
                    aria-label={`Compare #${pr.number}`}
                    checked={picked.includes(pr.number)}
                    onCheckedChange={() => toggle(pr.number)}
                    className="mt-0.5"
                  />
                  <span className="mt-0.5">
                    <StateIcon state={pullState(pr)} />
                  </span>
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                      <Link
                        to="/$owner/$repo/pull/$number"
                        params={{ ...r, number: pr.number }}
                        className="truncate text-sm font-medium hover:underline"
                      >
                        {pr.title}
                      </Link>
                      <span className="text-muted-foreground text-xs">#{pr.number}</span>
                      {agent && <LabelBadge label={agent} />}
                    </div>
                    <div className="text-muted-foreground flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
                      <BranchName>{pr.head.ref}</BranchName>
                      {v?.worst ? (
                        <span data-verdict={v.worst}>
                          <VerdictBadge verdict={v.worst} />
                        </span>
                      ) : (
                        <span data-verdict="none">No verdict yet</span>
                      )}
                      {v?.with.map((o) => (
                        <span key={o.ref}>
                          with {o.pr_number ? `#${o.pr_number}` : o.ref.replace("refs/heads/", "")}
                          {o.files?.length ? ` in ${o.files.join(", ")}` : ""}
                        </span>
                      ))}
                    </div>
                  </div>
                  {look && checks && checks.total > 0 && (
                    <span
                      className="text-muted-foreground mt-0.5 flex shrink-0 items-center gap-1 text-xs tabular-nums"
                      title={`${look.label}: ${checks.passed} of ${checks.total} passed`}
                      data-ci={checks.state}
                    >
                      <StateIconOf {...look} className="size-3.5" />
                      {checks.passed}/{checks.total}
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
        </section>
      ))}
      <ComparePicked {...r} picked={picked} onClear={() => setPicked([])} />
    </div>
  );
}

// The two picked PRs' changed files side by side, the paths both touch first.
function ComparePicked({
  picked,
  onClear,
  ...r
}: Repo & { picked: number[]; onClear: () => void }) {
  const files = useQueries({
    queries: picked.map((number) => pullFilesQuery({ ...r, number })),
  });
  if (picked.length < 2)
    return (
      <p className="text-muted-foreground flex items-center gap-1.5 border-t px-4 py-2 text-xs">
        <HugeiconsIcon icon={GitCompareIcon} strokeWidth={2} className="size-3.5" />
        Pick two pull requests to compare their changes.
      </p>
    );
  const [a, b] = files.map((q) => new Set((q.data ?? []).map((f) => f.filename)));
  const both = [...a].filter((f) => b.has(f));
  return (
    <div className="flex flex-col gap-2 border-t px-4 py-3" data-compare={picked.join(",")}>
      <div className="flex items-center gap-2 text-xs font-medium">
        <HugeiconsIcon icon={GitCompareIcon} strokeWidth={2} className="size-3.5" />
        Comparing #{picked[0]} and #{picked[1]}
        <Button size="xs" variant="ghost" className="ml-auto" onClick={onClear}>
          Clear
        </Button>
      </div>
      {files.some((q) => q.isPending) ? (
        <p className="text-muted-foreground text-xs">Loading files…</p>
      ) : (
        <div className="grid gap-3 text-xs sm:grid-cols-2">
          {picked.map((n, i) => (
            <div key={n} className="flex min-w-0 flex-col gap-1">
              <Link
                to="/$owner/$repo/pull/$number"
                params={{ ...r, number: n }}
                search={{ tab: "files" }}
                className="font-medium hover:underline"
              >
                #{n}: {files[i].data?.length ?? 0} file{files[i].data?.length === 1 ? "" : "s"}
              </Link>
              <ul className="flex flex-col gap-0.5 font-mono">
                {(files[i].data ?? [])
                  .slice()
                  .sort(
                    (x, y) => Number(both.includes(y.filename)) - Number(both.includes(x.filename)),
                  )
                  .map((f) => (
                    <li
                      key={f.filename}
                      className={
                        both.includes(f.filename)
                          ? "text-warning-foreground dark:text-warning"
                          : "text-muted-foreground"
                      }
                      data-shared={both.includes(f.filename) || undefined}
                    >
                      {f.filename} <span className="text-success">+{f.additions}</span>{" "}
                      <span className="text-destructive">−{f.deletions}</span>
                    </li>
                  ))}
              </ul>
            </div>
          ))}
          <p className="text-muted-foreground sm:col-span-2">
            {both.length
              ? `Both change ${both.join(", ")}. Merging one first leaves the other to rebase.`
              : "No file in common."}
          </p>
        </div>
      )}
    </div>
  );
}
