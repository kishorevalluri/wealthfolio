import type { ImportAssetCandidate } from "@/lib/types";

interface CandidateRow {
  activityType?: string;
  subtype?: string | null;
  candidate: ImportAssetCandidate;
}

const CONVERSION_SUBTYPE = /^(CONVERSION|SPIN_OFF)_(IN|OUT)$/i;

/**
 * The issuer and security type of an Indian share's ISIN (`INE`, issuer code,
 * `01`). A split or face value change renumbers only what follows.
 */
function shareKey(isin: string | undefined): string | undefined {
  const value = isin?.trim().toUpperCase();
  return value && /^INE[A-Z0-9]{4}01[A-Z0-9]{3}$/.test(value)
    ? value.slice(0, 9)
    : undefined;
}

/**
 * Looks up every ISIN of one Indian share under one ISIN, so trades before and
 * after a split land on one asset: the ISIN already in the portfolio, else the
 * newest in the file. A share with a conversion row is left alone, because a
 * conversion needs two assets.
 */
export function alignIsinSerials(
  rows: CandidateRow[],
  existingIsins: string[],
): ImportAssetCandidate[] {
  const converted = new Set(
    rows
      .filter((row) => CONVERSION_SUBTYPE.test(row.subtype ?? ""))
      .map((row) => shareKey(row.candidate.isin)),
  );
  const newest = new Map<string, string>();
  const held = new Map<string, Set<string>>();
  for (const isin of existingIsins) {
    const key = shareKey(isin);
    if (key)
      held.set(
        key,
        (held.get(key) ?? new Set()).add(isin.trim().toUpperCase()),
      );
  }
  for (const { candidate } of rows) {
    const key = shareKey(candidate.isin);
    const isin = candidate.isin?.trim().toUpperCase();
    if (key && isin && isin > (newest.get(key) ?? "")) newest.set(key, isin);
  }

  return rows.map(({ candidate }) => {
    const key = shareKey(candidate.isin);
    if (!key || converted.has(key)) return candidate;
    const inPortfolio = held.get(key);
    const own = candidate.isin?.trim().toUpperCase();
    // Two assets of one share already: keep each row on its own.
    if (inPortfolio && inPortfolio.size > 1) return candidate;
    const isin = inPortfolio ? [...inPortfolio][0] : newest.get(key);
    if (!isin || isin === own) return candidate;
    const symbol =
      candidate.symbol.trim().toUpperCase() === own ? isin : candidate.symbol;
    return { ...candidate, symbol, isin };
  });
}
