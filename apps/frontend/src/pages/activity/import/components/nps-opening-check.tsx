import { useQuery } from "@tanstack/react-query";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { getHoldingsList, searchActivities } from "@/adapters";
import { QueryKeys } from "@/lib/query-keys";
import type { DraftActivity } from "../context";
import { bulkUnskipDrafts } from "../context/import-actions";
import { useImportContext } from "../context/import-context";
import { isNpsOpeningDraft, NPS_OPENING_SKIP_REASON } from "../utils/draft-utils";
import { npsOpeningShortfalls } from "../utils/nps-openings";
import { ImportAlert } from "./import-alert";

/**
 * An NPS statement starts with the units already held. Its opening rows are
 * left out of the import, as earlier statements usually brought those units
 * in. When the account lacks them (the earlier statements were never
 * imported), this says which statement to add, and offers to add the opening
 * units at an estimated cost instead.
 */
export function NpsOpeningCheck({ drafts }: { drafts: DraftActivity[] }) {
  const openings = useMemo(
    () =>
      drafts.filter(
        (d) =>
          isNpsOpeningDraft(d) &&
          d.status === "skipped" &&
          d.skipReason === NPS_OPENING_SKIP_REASON,
      ),
    [drafts],
  );
  const accountIds = useMemo(
    () => [...new Set(openings.map((d) => d.accountId).filter(Boolean))],
    [openings],
  );
  if (openings.length === 0) return null;
  return (
    <>
      {accountIds.map((accountId) => (
        <AccountOpeningCheck
          key={accountId}
          accountId={accountId}
          drafts={drafts.filter((d) => d.accountId === accountId)}
        />
      ))}
    </>
  );
}

function AccountOpeningCheck({
  accountId,
  drafts,
}: {
  accountId: string;
  drafts: DraftActivity[];
}) {
  const { t } = useTranslation();
  const { dispatch } = useImportContext();

  const holdingsQuery = useQuery({
    queryKey: [QueryKeys.HOLDINGS, { type: "account", accountId }, { includeClosed: true }],
    queryFn: () => getHoldingsList({ type: "account", accountId }, { includeClosed: true }),
    enabled: !!accountId,
  });
  const activitiesQuery = useQuery({
    queryKey: [QueryKeys.ACTIVITIES, "nps-openings", accountId],
    queryFn: async () =>
      (
        await searchActivities(
          0,
          Number.MAX_SAFE_INTEGER,
          {
            accountIds: [accountId],
            activityTypes: ["BUY", "SELL", "TRANSFER_IN", "TRANSFER_OUT"],
          },
          "",
        )
      ).data,
    enabled: !!accountId,
  });

  const shortfalls = useMemo(() => {
    if (!holdingsQuery.data || !activitiesQuery.data) return null;
    return npsOpeningShortfalls({
      drafts,
      holdings: holdingsQuery.data.map((h) => ({
        assetId: h.instrument?.id,
        symbol: h.instrument?.symbol,
        name: h.instrument?.name,
        quantity: h.quantity,
      })),
      activities: activitiesQuery.data.map((a) => ({
        assetId: a.assetId,
        activityType: a.activityType,
        date: a.date,
        quantity: a.quantity,
      })),
    });
  }, [activitiesQuery.data, drafts, holdingsQuery.data]);

  if (!shortfalls || shortfalls.length === 0) return null;

  const missingOnly = shortfalls.filter((s) => s.account <= 0);
  return (
    <ImportAlert
      variant="warning"
      title={t("activity:import.review.npsOpening.title", {
        date: shortfalls[0].date,
      })}
      description={t("activity:import.review.npsOpening.description")}
    >
      <table className="mt-2 w-full text-xs">
        <thead>
          <tr className="text-muted-foreground">
            <th className="py-1 text-start font-medium">
              {t("activity:import.review.npsOpening.scheme")}
            </th>
            <th className="py-1 text-end font-medium">
              {t("activity:import.review.npsOpening.statement")}
            </th>
            <th className="py-1 text-end font-medium">
              {t("activity:import.review.npsOpening.account")}
            </th>
          </tr>
        </thead>
        <tbody>
          {shortfalls.map((s) => (
            <tr key={s.rowIndex}>
              <td className="py-1">{s.scheme}</td>
              <td className="py-1 text-end tabular-nums">{Number(s.statement.toFixed(4))}</td>
              <td className="py-1 text-end tabular-nums">{Number(s.account.toFixed(4))}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {missingOnly.length > 0 && (
        <div className="mt-3 flex flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="outline"
            onClick={() => dispatch(bulkUnskipDrafts(missingOnly.map((s) => s.rowIndex)))}
          >
            {t("activity:import.review.npsOpening.include")}
          </Button>
          <span className="text-muted-foreground text-xs">
            {t("activity:import.review.npsOpening.includeHelp")}
          </span>
        </div>
      )}
    </ImportAlert>
  );
}
