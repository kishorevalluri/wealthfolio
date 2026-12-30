import type { Quote } from "@/lib/types";

/** A cost share worked out from market prices, for the user to check. */
export interface DemergerCostShareEstimate {
  /** Percentage of the cost that moves to the new shares, 0 to 100. */
  percent: number;
  /** Day of the prices used (YYYY-MM-DD). */
  priceDate: string;
}

const day = (quote: Quote) => quote.timestamp.slice(0, 10);

/** How long after the demerger a common price day may be. */
const MAX_DAYS_AFTER = 30;

/**
 * Prices that can be used: market closes as traded. Yahoo restates past
 * closes for later splits while the units are as held on the demerger day,
 * and purchase-cost quotes are not market prices.
 */
const usable = (quote: Quote) => {
  const source = quote.dataSource?.toUpperCase();
  return quote.close > 0 && source !== "YAHOO" && source !== "COST";
};

const daysBetween = (from: string, to: string) =>
  (Date.parse(`${to}T00:00:00Z`) - Date.parse(`${from}T00:00:00Z`)) / 86_400_000;

/**
 * Estimates a demerger's cost share from closing prices: on the first day
 * on or after the demerger that both companies have a price, the new
 * shares' value over the value of both. The company's announced ratio
 * (from the net worth of the demerged business, Section 49(2C)) is the one
 * to use; this is a starting point when there is none to hand. Only
 * as-traded prices in one currency within 30 days of the demerger count.
 */
export function estimateDemergerCostShare(
  parentQuotes: Quote[],
  childQuotes: Quote[],
  parentUnits: number,
  childUnits: number,
  demergerDate: string,
): DemergerCostShareEstimate | null {
  if (!(parentUnits > 0) || !(childUnits > 0)) return null;
  const parentByDay = new Map<string, Quote>();
  for (const quote of parentQuotes) {
    if (usable(quote)) parentByDay.set(day(quote), quote);
  }
  const childDays = childQuotes
    .filter(
      (quote) =>
        usable(quote) &&
        day(quote) >= demergerDate &&
        daysBetween(demergerDate, day(quote)) <= MAX_DAYS_AFTER,
    )
    .sort((a, b) => day(a).localeCompare(day(b)));
  for (const quote of childDays) {
    const parent = parentByDay.get(day(quote));
    if (parent == null || parent.currency !== quote.currency) continue;
    const childValue = quote.close * childUnits;
    const total = childValue + parent.close * parentUnits;
    if (!(total > 0)) return null;
    return {
      percent: Math.round((childValue / total) * 10000) / 100,
      priceDate: day(quote),
    };
  }
  return null;
}
