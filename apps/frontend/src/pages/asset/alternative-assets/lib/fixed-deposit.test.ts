import { describe, expect, it } from "vitest";
import { fixedDepositInputValid, fixedDepositMetadata, isFixedDeposit } from "./fixed-deposit";

describe("fixed deposit terms", () => {
  const input = {
    principal: "100000",
    ratePct: "7.1",
    startDate: "2025-04-01",
    maturityDate: "2026-04-01",
  };

  it("accepts complete terms and rejects a maturity before the start", () => {
    expect(fixedDepositInputValid(input)).toBe(true);
    expect(fixedDepositInputValid({ ...input, maturityDate: "2025-03-01" })).toBe(false);
    expect(fixedDepositInputValid({ ...input, ratePct: "" })).toBe(false);
    expect(fixedDepositInputValid({ ...input, principal: "0" })).toBe(false);
  });

  it("stores flat keys with quarterly cumulative defaults", () => {
    const metadata = fixedDepositMetadata(input);
    expect(metadata).toEqual({
      sub_type: "fixed_deposit",
      fd_principal: "100000",
      fd_rate_pct: "7.1",
      fd_start_date: "2025-04-01",
      fd_maturity_date: "2026-04-01",
      fd_compounding: "quarterly",
      fd_payout: "cumulative",
    });
    expect(isFixedDeposit(metadata)).toBe(true);
    expect(isFixedDeposit({ sub_type: "art" })).toBe(false);
  });
});
