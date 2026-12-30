import { describe, expect, it } from "vitest";
import type { IndianCapitalGainCalculation, IndianGainWorkings } from "@/lib/types";
import { buildSaleWorkings, gainTypeLabel, groupSales, monthsHeld } from "./sale-workings";

const workings = (over: Partial<IndianGainWorkings> = {}): IndianGainWorkings => ({
  saleActivityId: "sell-1",
  accountId: "acc",
  costBasisMethod: "FIFO",
  longTermAfterMonths: 12,
  costRule: "actual",
  saleStt: "0",
  purchaseStt: "0",
  ...over,
});

const calc = (
  over: Partial<IndianCapitalGainCalculation>,
  w: Partial<IndianGainWorkings> = {},
): IndianCapitalGainCalculation => ({
  disposalId: "d1",
  lotId: "l1",
  assetId: "INFY",
  assetName: "Infosys",
  classification: "equity_listed",
  taxSection: "sec112a",
  acquisitionDate: "2017-01-05",
  disposalDate: "2026-03-12",
  holdingPeriod: "long_term",
  actualCost: "27000",
  deemedCost: "33500",
  proceeds: "48000",
  grossGain: "14476",
  taxableGain: "14476",
  applicableTaxRate: "0.125",
  estimatedTax: "1809.5",
  quantity: "30",
  fmvPerUnit2018: "1116.67",
  transferExpenses: "24",
  workings: workings({ costRule: "grandfathered", ...w }),
  ...over,
});

const text = (blocks: ReturnType<typeof buildSaleWorkings>) =>
  blocks.flatMap((b) => b.steps.flatMap((s) => [s.title, s.section ?? "", ...s.lines])).join("\n");

describe("sale workings", () => {
  const longLot = calc({});
  const shortLot = calc({
    disposalId: "d2",
    lotId: "l2",
    taxSection: "sec111a",
    holdingPeriod: "short_term",
    acquisitionDate: "2025-06-03",
    actualCost: "30000",
    deemedCost: "30000",
    proceeds: "32000",
    grossGain: "1984",
    applicableTaxRate: "0.2",
    quantity: "20",
    fmvPerUnit2018: undefined,
    transferExpenses: "16",
    workings: workings({ costRule: "actual", purchaseStt: "30", saleStt: "32" }),
  });

  it("groups the lots of one sell into one sale, oldest purchase first", () => {
    const groups = groupSales([shortLot, longLot]);
    expect(groups).toHaveLength(1);
    const [sale] = groups;
    expect(sale.quantity).toBe(50);
    expect(sale.saleValue).toBe(80000);
    expect(sale.costForTax).toBe(63500);
    expect(sale.gain).toBe(16460);
    expect(sale.lots.map((l) => l.lotId)).toEqual(["l1", "l2"]);
  });

  it("falls back to the disposal id when workings are missing", () => {
    const groups = groupSales([
      { ...longLot, workings: undefined },
      { ...shortLot, workings: undefined },
    ]);
    expect(groups).toHaveLength(2);
  });

  it("explains each step with its section", () => {
    const [sale] = groupSales([longLot, shortLot]);
    const all = text(buildSaleWorkings(sale, 2025, "Zerodha"));
    expect(all).toContain("You sold 50 units of Infosys in Zerodha on 12 Mar 2026");
    expect(all).toContain("oldest purchases are matched first");
    expect(all).toContain("Sec 45(2A)");
    expect(all).toContain("Listed shares are long-term when held for more than 12 months");
    expect(all).toContain("Sec 2(42A)");
    expect(all).toContain("Bought on or before 31 Jan 2018");
    expect(all).toContain("Sec 55(2)(ac)");
    expect(all).toContain("STT of ₹30 paid when buying is not part of the cost.");
    expect(all).toContain("STT on the sale (₹32) is not allowed as a deduction.");
    expect(all).toContain("Long-term on shares and equity funds, 12.5%, Sec 112A");
    expect(all).toContain("Short-term on shares and equity funds, 20%, Sec 111A");
  });

  it("uses the 2025 Act numbers from FY 2026-27 with the old ones beside them", () => {
    expect(gainTypeLabel(longLot, 2026)).toBe(
      "Long-term on shares and equity funds, 12.5%, Sec 198 (was 112A)",
    );
    const [sale] = groupSales([longLot]);
    const all = text(buildSaleWorkings(sale, 2026));
    expect(all).toContain("Sec 90 (was 55(2)(ac))");
    expect(all).toContain("Sec 2(101) (was 2(42A))");
  });

  it("explains indexation, Section 50AA and losses", () => {
    const debt = calc(
      {
        classification: "debt_mf",
        taxSection: "sec112",
        acquisitionDate: "2019-04-10",
        disposalDate: "2024-06-01",
        actualCost: "100000",
        deemedCost: "125605.54",
        proceeds: "150000",
        grossGain: "24394.46",
        applicableTaxRate: "0.2",
        transferExpenses: "0",
      },
      { costRule: "indexed", ciiPurchase: "289", ciiSale: "363", longTermAfterMonths: 36 },
    );
    const indexed = text(buildSaleWorkings(groupSales([debt])[0], 2024));
    expect(indexed).toContain("₹1,00,000 × 363 ÷ 289");
    expect(indexed).toContain("Sec 48, second proviso");

    const fiftyAa = calc(
      {
        classification: "debt_mf",
        taxSection: "sec50aa",
        holdingPeriod: "short_term",
        acquisitionDate: "2023-06-01",
        grossGain: "-500",
        applicableTaxRate: "0",
      },
      { costRule: "actual" },
    );
    const st = text(buildSaleWorkings(groupSales([fiftyAa])[0], 2025));
    expect(st).toContain("Debt fund units bought on or after 1 Apr 2023 are always short-term");
    expect(st).toContain("Sec 50AA");
    expect(st).toContain("carried forward for 8 years");
    expect(st).toContain("Sec 70, Sec 74");
  });

  it("names other matching methods, gold fund 50AA, merged lots and intraday units", () => {
    const lifo = calc({}, { costBasisMethod: "LIFO" });
    expect(text(buildSaleWorkings(groupSales([lifo])[0], 2025))).toContain(
      "This account matches sales by lifo",
    );

    const gold = calc(
      {
        classification: "non_equity_etf",
        taxSection: "sec50aa",
        holdingPeriod: "short_term",
        acquisitionDate: "2023-06-01",
        disposalDate: "2025-03-01",
        applicableTaxRate: "0",
      },
      { costRule: "actual" },
    );
    const goldText = text(buildSaleWorkings(groupSales([gold])[0], 2024));
    expect(goldText).toContain("Gold, international and other non-equity fund units");
    expect(goldText).not.toContain("Debt fund");

    const merged = calc(
      { fmvPerUnit2018: undefined },
      { costRule: "grandfathering_no_value", fmvSourceAssetName: "HDFC Ltd" },
    );
    expect(text(buildSaleWorkings(groupSales([merged])[0], 2025))).toContain(
      "Setting that value on HDFC Ltd's page",
    );

    const sameDay = calc({}, { costBasisMethod: "FIFO_SAME_DAY" });
    const [group] = groupSales(
      [sameDay],
      [
        {
          disposalId: "x",
          assetId: "INFY",
          assetName: "Infosys",
          date: "2026-03-12",
          quantity: "5",
          proceeds: "0",
          cost: "0",
          profit: "0",
        },
      ],
    );
    expect(group.intradayUnits).toBe(5);
    expect(text(buildSaleWorkings(group, 2025))).toContain(
      "5 units were bought and sold the same day",
    );
  });

  it("explains a demerger's split of cost, 31 Jan 2018 value and purchase date", () => {
    const child = calc(
      { assetName: "Example Spinco" },
      { fmvSourceAssetName: "Example Parent", demergerShare: "0.25", demergerReceived: true },
    );
    const childText = text(buildSaleWorkings(groupSales([child])[0], 2025));
    expect(childText).toContain(
      "These shares came from Example Parent in a demerger. 25% of its cost and of its 31 Jan 2018 value moved to them (Sec 49(2C), Sec 49(2D)).",
    );
    expect(childText).toContain("Counted from when you bought Example Parent");
    expect(childText).not.toContain("in a merger");

    const parent = calc({}, { demergerShare: "0.75" });
    const parentText = text(buildSaleWorkings(groupSales([parent])[0], 2026));
    expect(parentText).toContain(
      "After a demerger these shares kept 75% of their cost and of their 31 Jan 2018 value",
    );
    expect(parentText).toContain("Sec 73 (was 49(2C))");
    expect(parentText).not.toContain("Counted from when you bought");

    const unset = calc(
      { fmvPerUnit2018: undefined },
      {
        costRule: "grandfathering_no_value",
        fmvSourceAssetName: "Example Parent",
        demergerShare: "0.25",
        demergerReceived: true,
      },
    );
    expect(text(buildSaleWorkings(groupSales([unset])[0], 2025))).toContain(
      "which demerged these shares",
    );

    // The parent's kept shares, later merged into another company.
    const merged = calc(
      { assetName: "Example Newco" },
      { fmvSourceAssetName: "Example Parent", demergerShare: "0.75", demergerReceived: false },
    );
    const mergedText = text(buildSaleWorkings(groupSales([merged])[0], 2025));
    expect(mergedText).toContain(
      "These units came from Example Parent, which kept 75% of its cost and of its 31 Jan 2018 value after a demerger",
    );
    expect(mergedText).not.toContain("Counted from when you bought");
  });

  it("counts whole months held", () => {
    expect(monthsHeld("2025-03-12", "2026-03-12")).toBe(12);
    expect(monthsHeld("2025-03-13", "2026-03-12")).toBe(11);
  });
});
