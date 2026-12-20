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

/** Whether the entered terms are complete and consistent. */
export function fixedDepositInputValid(input: Partial<FixedDepositInput>): boolean {
  const principal = Number(input.principal);
  const rate = Number(input.ratePct);
  return (
    Number.isFinite(principal) &&
    principal > 0 &&
    input.ratePct !== undefined &&
    input.ratePct.trim() !== "" &&
    Number.isFinite(rate) &&
    rate >= 0 &&
    rate <= 100 &&
    !!input.startDate &&
    !!input.maturityDate &&
    input.maturityDate > input.startDate
  );
}

/** Metadata to store on the asset for these terms. */
export function fixedDepositMetadata(input: FixedDepositInput): Record<string, string> {
  return {
    sub_type: FIXED_DEPOSIT_SUB_TYPE,
    fd_principal: input.principal.trim(),
    fd_rate_pct: input.ratePct.trim(),
    fd_start_date: input.startDate,
    fd_maturity_date: input.maturityDate,
    fd_compounding: input.compounding ?? "quarterly",
    fd_payout: input.payout ?? "cumulative",
  };
}

export function isFixedDeposit(metadata: Record<string, unknown> | null | undefined): boolean {
  return metadata?.sub_type === FIXED_DEPOSIT_SUB_TYPE;
}
