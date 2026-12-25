import type { ImportAssetCandidate } from "@/lib/types";
import { shareKey } from "./share-key";

interface CandidateRow {
  activityType?: string;
  subtype?: string | null;
  candidate: ImportAssetCandidate;
}

const CONVERSION_SUBTYPE = /^(CONVERSION|SPIN_OFF)_(IN|OUT)$/i;

/**
 * Looks up every ISIN of one Indian share under one ISIN, so trades before and
 * after a split land on one asset: the ISIN already in the portfolio, else the
 * newest in the file. A share with a conversion row to import is left alone,
 * because a conversion needs two assets.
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

interface ConversionDraft {
  subtype?: string | null;
  isin?: string;
  sourceGroupId?: string;
  status?: string;
  skipReason?: string;
  accountId?: string;
  activityDate?: string;
}

/**
 * Skips both rows of a split's ISIN change when the portfolio already holds the
 * share as one asset under the new ISIN: its trades from before and after are
 * on that asset, and the split is recorded there, so converting would count the
 * shares twice.
 *
 * It is not skipped when the file has this account's earlier trades under the
 * old ISIN and the account has nothing on the new one (`recorded`, as
 * `accountId|ISIN`): another account bought the share after the split.
 */
export function skipRecordedSplits<T extends ConversionDraft>(
  drafts: T[],
  existingIsins: string[],
  reason: string,
  recorded: ReadonlySet<string> = new Set(),
): T[] {
  const held = new Map<string, Set<string>>();
  for (const isin of existingIsins) {
    const key = shareKey(isin);
    if (key) held.set(key, (held.get(key) ?? new Set()).add(isin.trim().toUpperCase()));
  }
  const groupsToSkip = new Set(
    drafts
      .filter((d) => d.subtype === "CONVERSION_IN" && d.sourceGroupId)
      .filter((arriving) => {
        const key = shareKey(arriving.isin);
        const assets = key ? held.get(key) : undefined;
        if (assets?.size !== 1 || !assets.has(arriving.isin!.trim().toUpperCase())) return false;
        const leaving = drafts.find(
          (d) =>
            d.sourceGroupId === arriving.sourceGroupId &&
            d.subtype === "CONVERSION_OUT" &&
            shareKey(d.isin) === key,
        );
        if (!leaving) return false;
        if (recorded.has(`${arriving.accountId}|${arriving.isin!.trim().toUpperCase()}`)) {
          return true;
        }
        return !drafts.some(
          (d) =>
            !d.subtype?.startsWith("CONVERSION_") &&
            d.accountId === arriving.accountId &&
            d.isin?.trim().toUpperCase() === leaving.isin!.trim().toUpperCase() &&
            (d.activityDate ?? "") < (leaving.activityDate ?? ""),
        );
      })
      .map((d) => d.sourceGroupId),
  );
  if (groupsToSkip.size === 0) return drafts;
  return drafts.map((d) =>
    d.sourceGroupId && groupsToSkip.has(d.sourceGroupId)
      ? { ...d, status: "skipped", skipReason: reason }
      : d,
  );
}
