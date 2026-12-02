import { describe, expect, it } from "vitest";
import type { IndianCapitalGainCalculation } from "@/lib/types";
import { isIndiaSettings } from "@/lib/use-is-india";
import { buildFYOptions, needsFmv2018 } from "./tax-page";

const calc = (over: Partial<IndianCapitalGainCalculation>): IndianCapitalGainCalculation => ({
  disposalId: "d1",
  lotId: "l1",
  assetId: "INE002A01018",
  classification: "equity_listed",
  taxSection: "sec112a",
  acquisitionDate: "2017-06-01",
  disposalDate: "2025-06-01",
  holdingPeriod: "long_term",
  actualCost: "100",
  deemedCost: "100",
  proceeds: "200",
  grossGain: "100",
  taxableGain: "100",
  applicableTaxRate: "0.125",
  estimatedTax: "12.5",
  ...over,
});

describe("tax page helpers", () => {
  it("lists financial years back to FY 2017-18, newest first", () => {
    const options = buildFYOptions(2026);
    expect(options[0]).toEqual({ value: "2026", label: "FY 2026-27" });
    expect(options.at(-1)).toEqual({ value: "2017", label: "FY 2017-18" });
    expect(options).toHaveLength(10);
  });

  it("flags long-term equity bought before Feb 2018 with no 31 Jan 2018 price", () => {
    expect(needsFmv2018(calc({}))).toBe(true);
    expect(needsFmv2018(calc({ fmvPerUnit2018: "250.5" }))).toBe(false);
    expect(needsFmv2018(calc({ acquisitionDate: "2018-02-01" }))).toBe(false);
    expect(needsFmv2018(calc({ taxSection: "sec112" }))).toBe(false);
    expect(needsFmv2018(calc({ taxSection: "sec111a", holdingPeriod: "short_term" }))).toBe(false);
  });

  it("treats India region or rupee base currency as India", () => {
    expect(isIndiaSettings({ formattingRegion: "IN", baseCurrency: "USD" })).toBe(true);
    expect(isIndiaSettings({ formattingRegion: "system", baseCurrency: "INR" })).toBe(true);
    expect(isIndiaSettings({ formattingRegion: "US", baseCurrency: "USD" })).toBe(false);
    expect(isIndiaSettings(undefined)).toBe(false);
  });
});
