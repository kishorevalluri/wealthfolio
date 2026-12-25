import { getActivities, getAssets, logger } from "@/adapters";

/** The ISINs of the assets already in the portfolio; none if they can't load. */
export async function existingAssetIsins(): Promise<string[]> {
  try {
    const assets = await getAssets();
    return assets.flatMap((asset) => {
      const identifiers = asset.metadata?.identifiers as
        { isin?: unknown } | undefined;
      return typeof identifiers?.isin === "string" ? [identifiers.isin] : [];
    });
  } catch (error) {
    logger.warn(
      `Could not read asset ISINs before the import preview: ${error}`,
    );
    return [];
  }
}

/**
 * `accountId|ISIN` for each account with activity on an asset, for a file that
 * changes a share's ISIN (only then is it worth reading all activities).
 */
export async function accountIsins(
  drafts: { subtype?: string | null }[],
): Promise<Set<string>> {
  if (!drafts.some((draft) => draft.subtype === "CONVERSION_IN")) return new Set();
  try {
    const [assets, activities] = await Promise.all([getAssets(), getActivities()]);
    const isinByAsset = new Map(
      assets.flatMap((asset) => {
        const identifiers = asset.metadata?.identifiers as { isin?: unknown } | undefined;
        return typeof identifiers?.isin === "string"
          ? [[asset.id, identifiers.isin.trim().toUpperCase()] as const]
          : [];
      }),
    );
    return new Set(
      activities.flatMap((activity) => {
        const isin = isinByAsset.get(activity.assetId);
        return isin ? [`${activity.accountId}|${isin}`] : [];
      }),
    );
  } catch (error) {
    logger.warn(`Could not read recorded trades before the import preview: ${error}`);
    return new Set();
  }
}
