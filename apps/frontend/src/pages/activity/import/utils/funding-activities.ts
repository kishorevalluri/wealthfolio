import { formatZonedDateKey } from "@/features/spending/lib/timezone";
import { ActivityType } from "@/lib/constants";
import type { ActivityImport } from "@/lib/types";

import { npsSchemeKey } from "./statement-balances";

/**
 * Statements and contract notes list trades but never the bank transfers that
 * paid for them. Imported alone, every purchase takes the account's cash below
 * zero, so its value, Net Worth and returns come out wrong.
 *
 * These helpers add the missing money: for each account, day and currency, one
 * DEPOSIT for the cash that day's trades took out, or one WITHDRAWAL for the
 * cash they brought in. Cash then stays where it was, and returns count the
 * money that went in and came out on the right days.
 */

/** Activity types that move money in or out of an account. */
const CASH_FLOW_TYPES = new Set<string>([
  ActivityType.DEPOSIT,
  ActivityType.WITHDRAWAL,
  ActivityType.TRANSFER_IN,
  ActivityType.TRANSFER_OUT,
]);

function toNumber(value: ActivityImport["amount"]): number {
  if (value === null || value === undefined || value === "") return 0;
  const parsed = typeof value === "number" ? value : Number(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

/** Half a paisa or cent: totals this close to a trade's value match it. */
const HALF_MINOR_UNIT = 0.005;

/**
 * Signed cash effect of a BUY or SELL, worked out the way the import stores
 * it. A row's amount is the cash that moved, except that an amount equal to
 * quantity × price is a pre-charges value: charges are added to a purchase and
 * taken off a sale. A row without an amount is worked out from quantity ×
 * price and its charges. `null` for any other row or a trade without figures.
 */
export function tradeCashEffect(activity: ActivityImport): number | null {
  const type = activity.activityType;
  if (type !== ActivityType.BUY && type !== ActivityType.SELL) return null;

  const amount = Math.abs(toNumber(activity.amount));
  const gross = Math.abs(toNumber(activity.quantity) * toNumber(activity.unitPrice));
  const charges = Math.abs(toNumber(activity.fee)) + Math.abs(toNumber(activity.tax));
  const withCharges = type === ActivityType.BUY ? gross + charges : gross - charges;

  let cash: number;
  if (amount === 0) {
    if (gross === 0) return null;
    cash = withCharges;
  } else if (charges > 0 && gross > 0 && Math.abs(amount - gross) <= HALF_MINOR_UNIT) {
    cash = withCharges;
  } else {
    cash = amount;
  }
  return type === ActivityType.BUY ? -cash : cash;
}

/**
 * Whether a row is one leg of an NPS scheme switch: units sold from one
 * scheme and bought in another inside the same account (a change of scheme,
 * fund manager or asset mix ("Subscriber Initiated Scheme Preference
 * Change", "On Account of Subscriber Shifting"), or an automatic rebalancing). The money stays
 * in NPS, so no money in or out is added for it. A one-way switch from Tier
 * II to Tier I is left out: its two legs can be in different accounts.
 */
export function isNpsSwitch(activity: Pick<ActivityImport, "symbol" | "comment">): boolean {
  if (!npsSchemeKey(activity.symbol)) return false;
  const text = activity.comment ?? "";
  return (
    /switch|rebalanc|(scheme|pfm|preference)\s*(\w+\s+)?change|change\s+(of|in)\s+(scheme|pfm)|pfm\s*change|shifting/i.test(
      text,
    ) && !/one\s*-?\s*way/i.test(text)
  );
}

/** Whether a row moves money in or out rather than trading. */
function isCashFlow(activity: ActivityImport): boolean {
  if (!CASH_FLOW_TYPES.has(activity.activityType)) return false;
  // A transfer of shares between accounts carries a symbol; it moves no money.
  return !activity.symbol?.trim() && !activity.assetId;
}

/**
 * Whether adding money in and out suits these rows: they include trades and
 * no deposits, withdrawals or cash transfers. A file that has its own cash
 * movements is left alone.
 */
export function shouldOfferFunding(activities: ActivityImport[]): boolean {
  return (
    activities.some((activity) => tradeCashEffect(activity) !== null) &&
    !activities.some(isCashFlow)
  );
}

/**
 * The calendar day of an import date in the app's time zone, which is the day
 * the portfolio counts it on. A date parsed from a file is midnight in the
 * browser's zone, so in India its UTC form falls on the day before.
 */
function dayOf(date: ActivityImport["date"], timezone?: string | null): string | null {
  if (typeof date === "string" && /^\d{4}-\d{2}-\d{2}$/.test(date.trim())) {
    return date.trim();
  }
  if (!date) return null;
  const instant = date instanceof Date ? date : new Date(date);
  return Number.isNaN(instant.getTime()) ? null : formatZonedDateKey(instant, timezone);
}

export interface FundingLabels {
  /** Comment on a deposit for a day's purchases. */
  deposit: string;
  /** Comment on a withdrawal for a day's sale proceeds. */
  withdrawal: string;
}

/**
 * One DEPOSIT or WITHDRAWAL per account, day and currency that nets out the
 * cash of that day's trades, by day in `timezone` (the app's). Days whose
 * trades net to zero get none. Rows are numbered after `firstLineNumber` so
 * they never take a file row's number.
 */
export function buildFundingActivities(
  activities: ActivityImport[],
  labels: FundingLabels,
  firstLineNumber: number,
  timezone?: string | null,
): ActivityImport[] {
  interface DayTotal {
    accountId: string;
    currency: string;
    date: ActivityImport["date"];
    cents: number;
  }
  const totals = new Map<string, DayTotal>();

  for (const activity of activities) {
    // A switch moves money between NPS schemes, not in or out.
    if (isNpsSwitch(activity)) continue;
    const cash = tradeCashEffect(activity);
    const day = dayOf(activity.date, timezone);
    if (cash === null || day === null || !activity.accountId) continue;
    const currency = activity.currency?.trim() ?? "";
    const key = `${activity.accountId}\u0000${day}\u0000${currency}`;
    const total = totals.get(key) ?? {
      accountId: activity.accountId,
      currency,
      date: activity.date,
      cents: 0,
    };
    // Whole paise or cents, so many rows don't build up rounding error.
    total.cents += Math.round(cash * 100);
    totals.set(key, total);
  }

  const funding: ActivityImport[] = [];
  for (const total of totals.values()) {
    if (total.cents === 0) continue;
    const isDeposit = total.cents < 0;
    funding.push({
      accountId: total.accountId,
      activityType: isDeposit ? ActivityType.DEPOSIT : ActivityType.WITHDRAWAL,
      date: total.date,
      symbol: "",
      amount: Math.abs(total.cents) / 100,
      currency: total.currency,
      comment: isDeposit ? labels.deposit : labels.withdrawal,
      isValid: true,
      isDraft: false,
      forceImport: false,
      lineNumber: firstLineNumber + funding.length + 1,
    });
  }
  return funding;
}
