import { describe, expect, it } from "vitest";
import type { IndianCapitalGainCalculation, IndianTaxWalkRow } from "@/lib/types";
import { calcWalkKey, walkRowKey, walkRowLines, walkRowTitle } from "./tax-walk";

const row = (over: Partial<IndianTaxWalkRow>): IndianTaxWalkRow => ({
  section: "sec112a",
  longTerm: true,
  rate: "0.125",
  beforeBudget2024: false,
  gains: "200000",
  losses: "10000",
  lossPassedOn: "0",
  stLossSetOff: "30000",
  ltLossSetOff: "0",
  bfStLossSetOff: "0",
  bfLtLossSetOff: "20000",
  exemption: "125000",
  taxable: "15000",
  tax: "1875",
  ...over,
});

describe("tax walk", () => {
  it("lists each step with its section, leaving out empty ones", () => {
    const lines = walkRowLines(row({}), 2025, 125_000);
    expect(lines.map((l) => [l.sign, l.amount, l.section])).toEqual([
      ["+", 200000, "Sec 48"],
      ["−", 10000, "Sec 70"],
      ["−", 30000, "Sec 70"],
      ["−", 20000, "Sec 74"],
      ["−", 125000, "Sec 112A"],
      ["=", 15000, undefined],
    ]);
    expect(lines[4].label).toContain("₹1,25,000");
  });

  it("stops at the loss passed on to other gains", () => {
    const lines = walkRowLines(
      row({
        section: "sec111a",
        longTerm: false,
        rate: "0.2",
        gains: "50000",
        losses: "80000",
        lossPassedOn: "30000",
        stLossSetOff: "0",
        bfLtLossSetOff: "0",
        exemption: "0",
        taxable: "0",
      }),
      2026,
      125_000,
    );
    expect(lines.at(-1)).toMatchObject({ sign: "→", amount: 30000, section: "Sec 108 (was 70)" });
    // Alone, nothing takes the loss: it is carried forward.
    expect(lines.at(-1)?.label).toContain("No other gains to set it against");
    const lossRow = row({
      section: "sec111a",
      longTerm: false,
      gains: "50000",
      losses: "80000",
      lossPassedOn: "30000",
      stLossSetOff: "0",
    });
    const used = walkRowLines(lossRow, 2025, 125_000, [lossRow, row({ stLossSetOff: "30000" })]);
    expect(used.at(-1)?.label).toBe(
      "Loss left over, set off against other short-term gains, then long-term gains",
    );
    const part = walkRowLines(lossRow, 2025, 125_000, [lossRow, row({ stLossSetOff: "10000" })]);
    expect(part.at(-1)?.label).toContain("the rest is carried forward (Sec 74)");
  });

  it("titles rows with plain words, rate and section", () => {
    expect(walkRowTitle(row({}), 2025)).toBe(
      "Long-term on shares and equity funds, 12.5%, Sec 112A",
    );
    expect(walkRowTitle(row({ section: null, longTerm: false, rate: "0" }), 2026)).toBe(
      "Short-term taxed at your slab rate, Sec 2(101) (was 2(42A))",
    );
    expect(
      walkRowTitle(row({ section: "sec112", rate: "0.2", beforeBudget2024: true }), 2024),
    ).toBe(
      "Long-term on other assets, 20% on cost indexed for inflation where the index is known, sold before 23 Jul 2024, Sec 112",
    );
  });

  it("matches sales to their row", () => {
    const calc = {
      taxSection: "sec112a",
      applicableTaxRate: 0.125,
    } as unknown as IndianCapitalGainCalculation;
    expect(calcWalkKey(calc)).toBe(walkRowKey(row({})));
    const slab = { taxSection: "sec50aa", applicableTaxRate: "0" } as IndianCapitalGainCalculation;
    expect(calcWalkKey(slab)).toBe(walkRowKey(row({ section: null, rate: "0" })));
    expect(calcWalkKey({ taxSection: "sec10_38" } as IndianCapitalGainCalculation)).toBeNull();
  });
});
