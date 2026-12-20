/**
 * Fixed deposits are alternative assets of kind Other whose terms are kept as
 * flat `fd_*` metadata keys. The backend values them from these terms
 * (crates/core/src/assets/fixed_deposit.rs); keep the keys in step.
 */
export const FIXED_DEPOSIT_SUB_TYPE = "fixed_deposit";

export const FD_COMPOUNDING = ["quarterly", "monthly", "half_yearly", "yearly", "simple"] as const;
export type FdCompounding = (typeof FD_COMPOUNDING)[number];

export const FD_PAYOUT = ["cumulative", "payout"] as const;
export type FdPayout = (typeof FD_PAYOUT)[number];

export interface FixedDepositInput {
  principal: string;
  ratePct: string;
  startDate: string;
  maturityDate: string;
  compounding?: FdCompounding;
  payout?: FdPayout;
}

/**
 * A plain decimal as the backend's Decimal parser accepts it ("7.1"), from
 * what was typed: a decimal comma is read as a point (only for rates, where
 * "7,1" can't be a thousands group); exponents, signs and grouping
 * separators are refused. `null` when it isn't one.
 */
export function plainDecimal(
  raw: string | undefined | null,
  { decimalComma = true }: { decimalComma?: boolean } = {},
): string | null {
  const trimmed = (raw ?? "").trim();
  const value = decimalComma ? trimmed.replace(",", ".") : trimmed;
  return /^\d+(\.\d+)?$/.test(value) ? value : null;
}

/** Whether the entered terms are complete and consistent. */
export function fixedDepositInputValid(input: Partial<FixedDepositInput>): boolean {
  const principal = plainDecimal(input.principal, { decimalComma: false });
  const rate = plainDecimal(input.ratePct);
  return (
    principal !== null &&
    Number(principal) > 0 &&
    rate !== null &&
    Number(rate) <= 100 &&
    !!input.startDate &&
    !!input.maturityDate &&
    input.maturityDate > input.startDate
  );
}

/** Metadata to store on the asset for these terms. Call after fixedDepositInputValid. */
export function fixedDepositMetadata(input: FixedDepositInput): Record<string, string> {
  return {
    sub_type: FIXED_DEPOSIT_SUB_TYPE,
    fd_principal: plainDecimal(input.principal, { decimalComma: false }) ?? input.principal.trim(),
    fd_rate_pct: plainDecimal(input.ratePct) ?? input.ratePct.trim(),
    fd_start_date: input.startDate,
    fd_maturity_date: input.maturityDate,
    fd_compounding: input.compounding ?? "quarterly",
    fd_payout: input.payout ?? "cumulative",
  };
}

export function isFixedDeposit(metadata: Record<string, unknown> | null | undefined): boolean {
  return metadata?.sub_type === FIXED_DEPOSIT_SUB_TYPE;
}

export interface FixedDepositTerms extends FixedDepositInput {
  closedOn?: string;
}

/** The terms stored on an asset, if it is a fixed deposit. */
export function fixedDepositTerms(
  metadata: Record<string, unknown> | null | undefined,
): FixedDepositTerms | null {
  if (!isFixedDeposit(metadata)) return null;
  const text = (key: string) => {
    const value = metadata?.[key];
    return typeof value === "string" && value.trim() ? value.trim() : undefined;
  };
  const terms: FixedDepositTerms = {
    principal: text("fd_principal") ?? "",
    ratePct: text("fd_rate_pct") ?? "",
    startDate: text("fd_start_date") ?? "",
    maturityDate: text("fd_maturity_date") ?? "",
    compounding: (text("fd_compounding") as FdCompounding | undefined) ?? "quarterly",
    payout: (text("fd_payout") as FdPayout | undefined) ?? "cumulative",
    closedOn: text("fd_closed_on"),
  };
  return fixedDepositInputValid(terms) ? terms : null;
}

const MONTHS: Record<FdCompounding, number | null> = {
  monthly: 1,
  quarterly: 3,
  half_yearly: 6,
  yearly: 12,
  simple: null,
};

const DAY_MS = 86_400_000;
const utc = (iso: string) => Date.parse(`${iso}T00:00:00Z`);
const addMonths = (iso: string, months: number) => {
  const [y, m, d] = iso.split("-").map(Number);
  // Same rule as chrono's checked_add_months: clamp to the month's last day.
  const last = new Date(Date.UTC(y, m - 1 + months + 1, 0)).getUTCDate();
  return new Date(Date.UTC(y, m - 1 + months, Math.min(d, last))).toISOString().slice(0, 10);
};

/**
 * The deposit's value at the end of `date` (YYYY-MM-DD), the same way the
 * backend works it out (crates/core/src/assets/fixed_deposit.rs). Used only to
 * draw the asset page's chart; the backend's value is what is stored.
 */
export function fixedDepositValueOn(terms: FixedDepositTerms, date: string): number {
  if (date < terms.startDate || (terms.closedOn && date >= terms.closedOn)) return 0;
  const principal = Number(terms.principal);
  if (terms.payout === "payout") return principal;
  const rate = Number(terms.ratePct) / 100;
  const end = date < terms.maturityDate ? date : terms.maturityDate;
  const simple = (amount: number, from: string, to: string) =>
    (amount * rate * Math.round((utc(to) - utc(from)) / DAY_MS)) / 365;
  const short = addMonths(terms.startDate, 6) > terms.maturityDate;
  const step = short ? null : MONTHS[terms.compounding ?? "quarterly"];
  let balance = principal;
  let periodStart = terms.startDate;
  if (step) {
    for (let k = 1; ; k++) {
      const next = addMonths(terms.startDate, step * k);
      if (next > end) break;
      balance += (balance * rate * step) / 12;
      periodStart = next;
    }
  }
  return Math.round((balance + simple(balance, periodStart, end)) * 100) / 100;
}

/** Month-end values from the start up to `today`, for the asset chart. */
export function fixedDepositSeries(
  terms: FixedDepositTerms,
  today: string,
): { date: string; value: number }[] {
  const last = terms.closedOn && terms.closedOn < today ? terms.closedOn : today;
  const points: { date: string; value: number }[] = [];
  let date = terms.startDate;
  while (date < last) {
    points.push({ date, value: fixedDepositValueOn(terms, date) });
    const [y, m] = date.split("-").map(Number);
    date = new Date(Date.UTC(y, m, 0)).toISOString().slice(0, 10);
    if (date <= points[points.length - 1].date) {
      date = new Date(Date.UTC(y, m + 1, 0)).toISOString().slice(0, 10);
    }
  }
  points.push({ date: last, value: fixedDepositValueOn(terms, last) });
  return points;
}
