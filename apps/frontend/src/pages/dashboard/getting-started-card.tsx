import { getGmailImportSettings, searchActivities } from "@/adapters";
import { useAccounts } from "@/hooks/use-accounts";
import { useHealthStatus } from "@/hooks/use-health";
import { profilePreferenceKey, readProfilePreference } from "@/hooks/use-persistent-state";
import { QueryKeys } from "@/lib/query-keys";
import { useIsIndia } from "@/lib/use-is-india";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@wealthfolio/ui/components/ui/card";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link } from "react-router-dom";
import { gettingStartedSteps } from "./getting-started";

const DISMISSED_KEY = "wealthfolio-india-getting-started-dismissed";
const VISITED_KEY = "wealthfolio-india-getting-started-visited";

function readVisited(): string[] {
  try {
    const value: unknown = JSON.parse(readProfilePreference(VISITED_KEY) ?? "[]");
    return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
  } catch {
    return [];
  }
}

/**
 * First steps for an Indian investor, ticked from what the app already holds.
 * Hidden once every step is done or the person closes it.
 */
export function GettingStartedCard() {
  const isIndia = useIsIndia();
  const [dismissed, setDismissed] = useState(() => readProfilePreference(DISMISSED_KEY) === "1");
  const [visited, setVisited] = useState(readVisited);
  const enabled = isIndia && !dismissed;
  const { accounts, isLoading: accountsLoading } = useAccounts();
  const { data: health, isLoading: healthLoading } = useHealthStatus();
  const { data: activityCount, isLoading: activitiesLoading } = useQuery({
    queryKey: [QueryKeys.ACTIVITIES, "getting-started-count"],
    queryFn: async () => (await searchActivities(0, 1, {}, "")).meta.totalRowCount,
    enabled,
    staleTime: 60_000,
  });
  const { data: gmail, isLoading: gmailLoading } = useQuery({
    queryKey: ["gmail-import-settings"],
    queryFn: getGmailImportSettings,
    enabled,
    retry: false,
  });

  if (!enabled) return null;
  // Wait for every fact, so steps don't flash undone or tick by default.
  if (accountsLoading || healthLoading || activitiesLoading || gmailLoading) return null;

  // No health result (not run or failed) is not a clean bill of health.
  const openIssues = health
    ? health.issues.filter((i) => i.severity !== "INFO").length
    : Number.POSITIVE_INFINITY;
  const steps = gettingStartedSteps({
    accounts: accounts?.length ?? 0,
    activities: activityCount ?? 0,
    gmailConnected: Boolean(gmail?.email && gmail.hasPassword),
    openIssues,
    visited,
  });
  const left = steps.filter((s) => !s.done).length;
  if (left === 0) return null;

  const markVisited = (id: string) => {
    if (visited.includes(id)) return;
    const next = [...visited, id];
    localStorage.setItem(profilePreferenceKey(VISITED_KEY), JSON.stringify(next));
    setVisited(next);
  };
  const dismiss = () => {
    localStorage.setItem(profilePreferenceKey(DISMISSED_KEY), "1");
    setDismissed(true);
  };

  return (
    <Card>
      <CardHeader className="flex flex-row items-start justify-between gap-2 space-y-0 pb-2">
        <div className="space-y-1">
          <CardTitle className="text-sm font-medium">Getting started</CardTitle>
          <p className="text-muted-foreground text-xs">
            {left} of {steps.length} steps left. Steps tick themselves as you go.
          </p>
        </div>
        <Button
          variant="ghost"
          size="icon"
          className="h-6 w-6"
          aria-label="Close getting started"
          onClick={dismiss}
        >
          <Icons.Close className="h-4 w-4" />
        </Button>
      </CardHeader>
      <CardContent>
        <ol className="space-y-3">
          {steps.map((step) => (
            <li key={step.id} className="flex items-start gap-3">
              {step.done ? (
                <Icons.CheckCircle className="text-success mt-0.5 h-4 w-4 shrink-0" />
              ) : (
                <Icons.Circle className="text-muted-foreground mt-0.5 h-4 w-4 shrink-0" />
              )}
              <div className="space-y-0.5">
                {step.done ? (
                  <span className="text-muted-foreground text-sm line-through">{step.title}</span>
                ) : (
                  <Link
                    to={step.to}
                    className="text-sm font-medium hover:underline"
                    onClick={() => markVisited(step.id)}
                  >
                    {step.title}
                  </Link>
                )}
                {!step.done && <p className="text-muted-foreground text-xs">{step.detail}</p>}
              </div>
            </li>
          ))}
        </ol>
      </CardContent>
    </Card>
  );
}
