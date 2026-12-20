import { describe, expect, it } from "vitest";
import { symbolIsIdentified, validateTickerSymbol } from "./validation-utils";

describe("validateTickerSymbol", () => {
  it("accepts supported ticker formats", () => {
    expect(validateTickerSymbol("AAPL")).toBe(true);
    expect(validateTickerSymbol("CASH:USD")).toBe(true);
    expect(validateTickerSymbol("BRK.B")).toBe(true);
    expect(validateTickerSymbol("GOLD_KRUGERRAND")).toBe(true);
    expect(validateTickerSymbol("FUND.CLASS_A")).toBe(true);
  });

  it("accepts the full supported length", () => {
    expect(validateTickerSymbol("A".repeat(21))).toBe(true);
    expect(validateTickerSymbol("A".repeat(100))).toBe(true);
  });

  it("bounds the complete symbol", () => {
    expect(validateTickerSymbol("A".repeat(101))).toBe(false);
    expect(validateTickerSymbol(`${"A".repeat(100)}.B`)).toBe(false);
    expect(validateTickerSymbol(`${"A".repeat(98)}-${"B".repeat(50)}`)).toBe(false);
  });

  it("rejects free text and whitespace", () => {
    expect(validateTickerSymbol("bad symbol")).toBe(false);
    expect(validateTickerSymbol("Some Company Inc.")).toBe(false);
  });
});

describe("symbolIsIdentified", () => {
  it("needs no symbol mapping for a fund named in full when the row has its ISIN", () => {
    const scheme = "Axis Liquid Fund - Direct Growth";
    expect(validateTickerSymbol(scheme)).toBe(false);
    expect(symbolIsIdentified(scheme, "INF846K01CX4")).toBe(true);
    expect(symbolIsIdentified(scheme, " inf846k01cx4 ")).toBe(true);
    expect(symbolIsIdentified(scheme, "")).toBe(false);
    expect(symbolIsIdentified(scheme, "NOT-AN-ISIN")).toBe(false);
    expect(symbolIsIdentified("AAPL")).toBe(true);
  });

  it("needs no symbol mapping for NPS schemes from a CDSL statement", () => {
    const scheme = "HDFC PENSION FUND SCHEME C - TIER I";
    expect(symbolIsIdentified(scheme, "", "NPS PRAN")).toBe(true);
    expect(symbolIsIdentified(scheme, "", " nps pran ")).toBe(true);
    expect(symbolIsIdentified(scheme, "", "1208160012345678")).toBe(false);
  });
});
