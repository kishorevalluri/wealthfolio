import { buildAssetResolutionInput } from "@/lib/asset-resolution-input";
import { ACTIVITY_SUBTYPES, ActivityType } from "@/lib/constants";
import { generateId } from "@/lib/id";
import type { ActivityCreate, CorporateActionProposal } from "@/lib/types";

/**
 * A merger proposal's two rows, as the conversion form saves them: the old
 * shares leave (CONVERSION_OUT) and the new company's shares arrive
 * (CONVERSION_IN) on the record date, keeping their cost and dates.
 */
export function mergerToActivities(
  p: CorporateActionProposal,
  sourceGroupId: string = generateId("wf-conversion"),
): ActivityCreate[] {
  if (p.kind !== "MERGER" || !p.toQuantity || !p.toSymbol) return [];
  const fraction =
    p.cashFraction && Number(p.cashFraction) > 0
      ? ` The ${p.cashFraction} share left over was paid in cash.`
      : "";
  const comment = `${p.subject}.${fraction}`;
  const base = {
    accountId: p.accountId,
    activityType: ActivityType.ADJUSTMENT,
    activityDate: p.activityDate,
    currency: "INR",
    comment,
    sourceGroupId,
  };
  return [
    {
      ...base,
      subtype: ACTIVITY_SUBTYPES.CONVERSION_OUT,
      quantity: p.heldQuantity,
      asset: { id: p.assetId },
    },
    {
      ...base,
      subtype: ACTIVITY_SUBTYPES.CONVERSION_IN,
      quantity: p.toQuantity,
      // An existing asset is named by its id alone, as the conversion form does.
      asset: p.toAssetId
        ? { id: p.toAssetId }
        : buildAssetResolutionInput({
            symbol: p.toSymbol,
            exchangeMic: "XNSE",
            quoteCcy: "INR",
            instrumentType: "EQUITY",
            name: p.toName,
          }),
    },
  ];
}
