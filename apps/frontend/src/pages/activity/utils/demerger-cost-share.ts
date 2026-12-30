import type { Quote } from "@/lib/types";

/** A cost share worked out from market prices, for the user to check. */
export interface DemergerCostShareEstimate {
  /** Percentage of the cost that moves to the new shares, 0 to 100. */
  percent: number;
  /** Day of the prices used (YYYY-MM-DD). */
  priceDate: string;
}

const day = (quote: Quote) => quote.timestamp.slice(0, 10);

/**
 * Estimates a demerger's cost share from closing prices: on the first day
 * on or after the demerger that both companies have a price, the new
 * shares' value over the value of both. The company's announced ratio
 * (from the net worth of the demerged business, Section 49(2C)) is the one
 * to use; this is a starting point when there is none to hand.
 */
export function estimateDemergerCostShare(
  parentQuotes: Quote[],
  childQuotes: Quote[],
  parentUnits: number,
  childUnits: number,
  demergerDate: string,
): DemergerCostShareEstimate | null {
  if (!(parentUnits > 0) || !(childUnits > 0)) return null;
  const parentByDay = new Map<string, number>();
  for (const quote of parentQuotes) {
    if (quote.close > 0) parentByDay.set(day(quote), quote.close);
  }
  const childDays = childQuotes
    .filter((quote) => quote.close > 0 && day(quote) >= demergerDate)
    .sort((a, b) => day(a).localeCompare(day(b)));
  for (const quote of childDays) {
    const parentClose = parentByDay.get(day(quote));
    if (parentClose == null) continue;
    const childValue = quote.close * childUnits;
    const total = childValue + parentClose * parentUnits;
    if (!(total > 0)) return null;
    return {
      percent: Math.round((childValue / total) * 10000) / 100,
      priceDate: day(quote),
    };
  }
  return null;
}
