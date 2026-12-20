import { describe, expect, it } from "vitest";
import {
  fixedDepositInputValid,
  fixedDepositMetadata,
  fixedDepositSeries,
  fixedDepositTerms,
  fixedDepositValueOn,
  isFixedDeposit,
  plainDecimal,
} from "./fixed-deposit";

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
    // The backend's decimal parser refuses these, so the form must too.
    expect(fixedDepositInputValid({ ...input, principal: "1e5" })).toBe(false);
    expect(fixedDepositInputValid({ ...input, ratePct: "-1" })).toBe(false);
    // A decimal comma is read as a point.
    expect(fixedDepositInputValid({ ...input, ratePct: "7,1" })).toBe(true);
    expect(fixedDepositMetadata({ ...input, ratePct: "7,1" }).fd_rate_pct).toBe("7.1");
    expect(plainDecimal("1,000.5")).toBe(null);
    // An amount's comma is a thousands group, never a decimal mark.
    expect(fixedDepositInputValid({ ...input, principal: "100,000" })).toBe(false);
  });

  it("values a deposit the same way as the backend", () => {
    const terms = fixedDepositTerms(
      fixedDepositMetadata({ ...input, ratePct: "7.2", maturityDate: "2026-04-01" }),
    );
    expect(terms).not.toBeNull();
    if (!terms) return;
    // Same figures as crates/core/src/assets/fixed_deposit.rs tests.
    expect(fixedDepositValueOn(terms, "2026-04-01")).toBe(107396.74);
    expect(fixedDepositValueOn(terms, "2025-07-01")).toBe(101800);
    expect(fixedDepositValueOn(terms, "2025-03-31")).toBe(0);
    const series = fixedDepositSeries(terms, "2025-08-15");
    expect(series.map((p) => p.date)).toEqual([
      "2025-04-01",
      "2025-04-30",
      "2025-05-31",
      "2025-06-30",
      "2025-07-31",
      "2025-08-15",
    ]);
    expect(fixedDepositTerms({ sub_type: "fixed_deposit", fd_principal: "1e5" })).toBeNull();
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
