import { getKnownMergerProposals } from "@/adapters";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Spinner } from "@wealthfolio/ui";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  CORPORATE_ACTIONS_QUERY_KEY,
  mergerDetail,
} from "../../components/corporate-actions-dialog";
import { mergerToActivities } from "../../components/merger-proposals";
import { useActivityMutations } from "../../hooks/use-activity-mutations";

export const KNOWN_MERGERS_QUERY_KEY = ["known-merger-proposals"];

/**
 * After an import: the mergers the built-in list finds for shares held on
 * their record date, added as conversions with one click. Reads local data
 * only.
 */
export function MergerProposalsPanel() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const { saveActivitiesMutation } = useActivityMutations();
  const [added, setAdded] = useState(0);
  const [failed, setFailed] = useState<string | null>(null);
  const query = useQuery({
    queryKey: KNOWN_MERGERS_QUERY_KEY,
    queryFn: getKnownMergerProposals,
    staleTime: 0,
    gcTime: 0,
    retry: false,
  });
  // A merger that came to less than one share needs the cash payment entered
  // by hand; it shows in the corporate actions dialog.
  const proposals = (query.data?.proposals ?? []).filter((p) => p.kind === "MERGER");

  if (added > 0) {
    return (
      <p className="text-success mb-8 text-sm" role="status">
        {t("activity:import.result.mergers_added", { count: added })}
      </p>
    );
  }
  if (proposals.length === 0) return null;

  const addAll = () => {
    const creates = proposals.flatMap((p) => mergerToActivities(p));
    setFailed(null);
    saveActivitiesMutation.mutate(
      { creates },
      {
        onSuccess: (result) => {
          // The save is all or nothing: on an error nothing was added.
          if (result.errors?.length) {
            setFailed(result.errors.map((e) => e.message).join("; "));
            return;
          }
          setAdded(proposals.length);
          void queryClient.invalidateQueries({ queryKey: KNOWN_MERGERS_QUERY_KEY });
          void queryClient.invalidateQueries({ queryKey: CORPORATE_ACTIONS_QUERY_KEY });
        },
      },
    );
  };

  return (
    <section className="bg-muted/40 mb-8 w-full max-w-xl rounded-md border p-4 text-sm">
      <h3 className="font-medium">
        {t("activity:import.result.mergers_title", { count: proposals.length })}
      </h3>
      <p className="text-muted-foreground mt-1">
        {t("activity:import.result.mergers_description")}
      </p>
      <ul className="divide-border mt-3 divide-y">
        {proposals.map((p) => (
          <li key={`${p.accountId}|${p.assetId}|${p.exDate}`} className="py-2">
            <div className="flex flex-wrap items-baseline gap-x-2">
              <span className="font-medium">{p.symbol}</span>
              <span className="text-muted-foreground">{p.accountName}</span>
              <span className="text-muted-foreground">{p.activityDate}</span>
            </div>
            <div>{p.subject}</div>
            <div className="text-muted-foreground">{mergerDetail(t, p)}</div>
          </li>
        ))}
      </ul>
      {failed && (
        <p className="text-destructive mt-2" role="alert">
          {t("activity:import.result.mergers_failed", { reason: failed })}
        </p>
      )}
      <div className="mt-3 flex justify-end">
        <Button onClick={addAll} disabled={saveActivitiesMutation.isPending}>
          {saveActivitiesMutation.isPending ? <Spinner className="me-2 size-4" /> : null}
          {t("activity:import.result.mergers_add", { count: proposals.length })}
        </Button>
      </div>
    </section>
  );
}
