import { getAssets, logger } from "@/adapters";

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
