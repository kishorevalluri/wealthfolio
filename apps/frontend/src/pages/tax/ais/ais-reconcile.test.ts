import { describe, expect, it } from "vitest";
import type { IndianCapitalGainCalculation, IndianTaxYearSummary } from "@/lib/types";
import { parseAisCsv, parseAisDate, parseAisFile, parseAmount } from "./ais-parser";
import {
  listedWholeAndPerLot,
  nameScore,
  reconcileAis,
  reconcileDividends,
  saleAdvice,
  type SaleFlag,
} from "./ais-reconcile";

function calc(overrides: Partial<IndianCapitalGainCalculation>): IndianCapitalGainCalculation {
  return {
    disposalId: "d",
    lotId: "l",
    assetId: "INFY",
    classification: "listed_equity" as IndianCapitalGainCalculation["classification"],
    taxSection: "sec112a",
    acquisitionDate: "2020-01-10",
    disposalDate: "2025-07-15",
    holdingPeriod: "long_term" as IndianCapitalGainCalculation["holdingPeriod"],
    actualCost: "10000",
    deemedCost: "10000",
    proceeds: "15000",
    grossGain: "5000",
    taxableGain: "5000",
    applicableTaxRate: "0.125",
    estimatedTax: "625",
    assetName: "Infosys Limited",
    isin: "INE009A01021",
    quantity: "10",
    salePricePerUnit: "1500",
    ...overrides,
  };
}

function summary(over: Partial<IndianTaxYearSummary>): IndianTaxYearSummary {
  return {
    fyStartYear: 2025,
    calculations: [],
    warnings: [],
    otherSources: {
      dividendsGross: "0",
      dividendsTds: "0",
      interestGross: "0",
      interestTds: "0",
      dividendsByPeriod: [],
      dividendsByAsset: [],
    },
    ...over,
  } as IndianTaxYearSummary;
}

describe("AIS parsing", () => {
  it("reads Indian dates and amounts", () => {
    expect(parseAisDate("15/07/2025")).toBe("2025-07-15");
    expect(parseAisDate("15-Jul-2025")).toBe("2025-07-15");
    expect(parseAisDate("2025-07-15T00:00:00")).toBe("2025-07-15");
    expect(parseAisDate("31/02/2025")).toBeUndefined();
    expect(parseAmount("₹ 1,23,456.70")).toBe(123456.7);
    expect(parseAmount("-")).toBeUndefined();
  });

  it("reads nested JSON, taking the code and company from the parent", () => {
    const json = JSON.stringify({
      financialYear: "FY 2025-26",
      info: [
        {
          informationCode: "TDS-194",
          informationDescription: "Dividend",
          informationSource: "INFOSYS LIMITED (BLRI03163G)",
          transactions: [
            { dateOfPaymentCredit: "30/06/2025", amountPaidCredited: "2200", taxDeducted: "220" },
          ],
        },
        {
          informationCode: "SFT-018",
          informationDescription: "Sale of securities and units of mutual fund",
          informationSource: "CDSL",
          transactions: [
            {
              dateOfSaleTransfer: "15/07/2025",
              securityName: "INFOSYS LTD",
              securityCode: "INE009A01021",
              quantity: "10",
              salePricePerUnit: "1500",
              salesConsideration: "15000",
              costOfAcquisition: "0",
            },
          ],
        },
      ],
    });
    const s = parseAisFile(json);
    expect(s.fyStartYear).toBe(2025);
    expect(s.dividends).toEqual([
      expect.objectContaining({ code: "TDS-194", date: "2025-06-30", amount: 2200, tds: 220 }),
    ]);
    expect(s.sales).toEqual([
      expect.objectContaining({
        code: "SFT-018",
        date: "2025-07-15",
        isin: "INE009A01021",
        quantity: 10,
        consideration: 15000,
        cost: 0,
        reportedBy: "CDSL",
      }),
    ]);
  });

  it("reads a CSV with a title line above its header", () => {
    const csv = [
      "SFT-018 Sale of securities and units of mutual fund",
      "Sr. No.,Date of Sale/Transfer,Security Name,Security Code,Quantity,Sales Price per unit,Sales Consideration,Cost of Acquisition",
      '1,15/07/2025,INFOSYS LTD,INE009A01021,10,1500,"15,000",',
    ].join("\n");
    const s = parseAisCsv(csv);
    expect(s.sales).toHaveLength(1);
    expect(s.sales[0].cost).toBeUndefined();
  });
});

describe("AIS reconciliation", () => {
  it("matches company names loosely", () => {
    expect(nameScore("INFOSYS LIMITED", "Infosys Ltd")).toBe(1);
    expect(nameScore("HDFC ASSET MANAGEMENT COMPANY LIMITED", "HDFCAMC")).toBeGreaterThan(0.6);
    expect(nameScore("TATA STEEL LIMITED", "TATA MOTORS LIMITED")).toBeLessThan(0.6);
  });

  it("matches a sale AIS dates on the settlement day and flags a ₹0 cost", () => {
    const result = reconcileAis(
      {
        dividends: [],
        skipped: 0,
        sales: [
          {
            code: "SFT-018",
            date: "2025-07-16",
            name: "INFOSYS LTD",
            isin: "INE009A01021",
            quantity: 10,
            consideration: 15000,
            cost: 0,
          },
        ],
      },
      summary({ calculations: [calc({})] }),
    );
    const [scrip] = result.scrips;
    expect(scrip.status).toBe("match");
    expect(scrip.rows[0].aisDate).toBe("2025-07-16");
    expect(scrip.rows[0].hints.join(" ")).not.toMatch(/day\(s\) later/);
    expect(scrip.rows[0].hints.join(" ")).toMatch(/cost as ₹0/);
  });

  it("matches a share AIS lists under its ISIN from before a split", () => {
    const result = reconcileAis(
      {
        dividends: [],
        skipped: 0,
        sales: [
          {
            code: "SFT-018",
            date: "2025-07-15",
            name: "UNRELATED NAME",
            isin: "INE000X01014",
            quantity: 10,
            consideration: 15000,
          },
        ],
      },
      summary({ calculations: [calc({ isin: "INE000X01022" })] }),
    );
    expect(result.scrips).toHaveLength(1);
    expect(result.scrips[0].status).toBe("match");
  });

  it("counts a sale two reporters both listed once", () => {
    const sale = {
      code: "SFT-018",
      date: "2025-07-15",
      name: "INFOSYS LTD",
      isin: "INE009A01021",
      quantity: 10,
      consideration: 15000,
    };
    const result = reconcileAis(
      {
        dividends: [],
        skipped: 0,
        sales: [
          { ...sale, reportedBy: "CDSL" },
          { ...sale, reportedBy: "ZERODHA" },
        ],
      },
      summary({ calculations: [calc({})] }),
    );
    expect(result.scrips[0].status).toBe("match");
    expect(result.scrips[0].rows[0].ais?.duplicated).toBe(true);
  });

  it("matches a fund redeemed lot by lot when AIS rounds each lot's units", () => {
    const lot = (quantity: string, acquisitionDate: string) =>
      calc({
        assetId: "QAFUND",
        assetName: "Sample Flexi Cap Fund - Direct Growth",
        isin: "INF000Q01AB3",
        disposalDate: "2025-08-11",
        acquisitionDate,
        quantity,
        proceeds: String(Number(quantity) * 61.37),
        salePricePerUnit: "61.37",
      });
    const entry = (quantity: number) => ({
      code: "SFT-018",
      date: "2025-08-11",
      name: "SAMPLE FLEXI CAP FUND DIRECT GROWTH",
      isin: "INF000Q01AB3",
      quantity,
      consideration: Number((quantity * 61.37).toFixed(2)),
    });
    const result = reconcileAis(
      {
        dividends: [],
        skipped: 0,
        // App units 12.347 + 20.114 + 7.093 = 39.554; AIS 12.35 + 20.11 + 7.09 = 39.55.
        sales: [entry(12.35), entry(20.11), entry(7.09)],
      },
      summary({
        calculations: [
          lot("12.347", "2021-03-02"),
          lot("20.114", "2021-04-05"),
          lot("7.093", "2021-05-03"),
        ],
      }),
    );
    expect(result.scrips[0].status).toBe("match");
    expect(result.scrips[0].rows[0].hints.join(" ")).not.toMatch(/Quantities differ/);
  });

  it("still flags a share sale that is a whole unit off", () => {
    const result = reconcileAis(
      {
        dividends: [],
        skipped: 0,
        sales: [
          {
            code: "SFT-018",
            date: "2025-07-15",
            name: "INFOSYS LTD",
            isin: "INE009A01021",
            quantity: 11,
            consideration: 15000,
          },
        ],
      },
      summary({ calculations: [calc({})] }),
    );
    expect(result.scrips[0].status).toBe("different");
    expect(result.scrips[0].rows[0].hints.join(" ")).toMatch(/AIS 11, app 10\./);
  });

  it("shows sales only one side has", () => {
    const result = reconcileAis(
      {
        dividends: [],
        skipped: 0,
        sales: [{ code: "SFT-018", date: "2025-09-01", name: "TCS LTD", consideration: 40000 }],
      },
      summary({ calculations: [calc({})] }),
    );
    expect(result.scrips.map((s) => s.status).sort()).toEqual(["ais-only", "app-only"]);
  });

  it("does not add SFT-015 and TDS-194 for the same dividends", () => {
    const rows = reconcileDividends(
      [
        { code: "SFT-015", company: "INFOSYS LIMITED", amount: 2200, tds: 0 },
        { code: "TDS-194", company: "INFOSYS LIMITED", amount: 2200, tds: 220 },
        { code: "SFT-015", company: "ITC LIMITED", amount: 1000, tds: 0 },
      ],
      [
        {
          assetId: "INFY",
          name: "Infosys Ltd",
          gross: 2200,
          tds: 220,
          payments: [{ date: "2025-06-30", gross: 2200, tds: 220 }],
        },
        { assetId: "ITC", name: "ITC Ltd", gross: 500, tds: 0, payments: [] },
        { assetId: "COAL", name: "Coal India Ltd", gross: 300, tds: 0, payments: [] },
      ],
    );
    const by = Object.fromEntries(rows.map((r) => [r.name, r]));
    expect(by["Infosys Ltd"].status).toBe("match");
    expect(by["ITC Ltd"].status).toBe("different");
    expect(by["ITC Ltd"].hints.join(" ")).toMatch(/exactly double/);
    expect(by["Coal India Ltd"].status).toBe("app-only");
  });

  it("uses a manual pairing when names differ too much", () => {
    const rows = reconcileDividends(
      [{ code: "SFT-015", company: "ITC HOTELS LIMITED", amount: 100, tds: 0 }],
      [{ assetId: "X1", name: "Something Else", gross: 100, tds: 0, payments: [] }],
      { "ITC HOTELS LIMITED": "X1" },
    );
    expect(rows).toHaveLength(1);
    expect(rows[0].status).toBe("match");
  });

  it("folds a renamed company's two AIS names into one row", () => {
    const rows = reconcileDividends(
      [
        { code: "SFT-015", company: "JUBILANT LIFE SCIENCES LIMITED", amount: 250, tds: 0 },
        { code: "TDS-194", company: "JUBILANT PHARMOVA LIMITED", amount: 250, tds: 0 },
      ],
      [{ assetId: "JUBLPHARMA", name: "Jubilant Pharmova Ltd", gross: 250, tds: 0, payments: [] }],
      { "JUBILANT LIFE SCIENCES LIMITED": "JUBLPHARMA" },
    );
    expect(rows).toHaveLength(1);
    expect(rows[0].status).toBe("match");
    expect(rows[0].aisCompanies).toHaveLength(2);
    expect(rows[0].hints[0]).toMatch(/2 names/);
  });

  it("reads the portal's AIS utility layout", () => {
    const label = (field: string) => ({ field, name: field });
    const json = JSON.stringify({
      header: { columnLabel: ["Financial Year"], columnData: ["2025-26"] },
      partB: {
        sections: [
          {
            sectionKey: "sft",
            elements: [
              {
                title: "Dividend",
                l2: {
                  columnData: [
                    ["Dividend", "SFT-015", "Dividend income", "ACME LIMITED (AAAAA0000A.AZ000)"],
                  ],
                },
                l1: {
                  columnLabel: ["tsnId", "reportedOn", "amtPaid", "status"].map(label),
                  columnData: [
                    ["1", "29/05/2026", "1,200.00", "Active"],
                    ["2", "29/05/2026", "100.00", "Inactive"],
                  ],
                },
              },
              {
                title: "Sale of securities and units of mutual fund",
                l2: {
                  columnData: [
                    [
                      "Sale",
                      "SFT-17-LES(M)",
                      "Sale of listed equity share",
                      "CENTRAL DEPOSITORY SERVICES(I) LIMITED (AAAAA0000A)",
                    ],
                  ],
                },
                l1: {
                  columnLabel: [
                    "tsnId",
                    "transferDate",
                    "securityName",
                    "debitType",
                    "creditType",
                    "assetType",
                    "quantity",
                    "sellPricePerUnit",
                    "salesConsideration",
                    "costOfAcquisition",
                    "status",
                  ].map(label),
                  columnData: [
                    [
                      "3",
                      "10/02/2026",
                      "INFOSYS LIMITED # EQUITY SHARES(INE009A01021)",
                      "Market",
                      "Market",
                      "Long term",
                      "1.00",
                      "1,500.00",
                      "1,500.00",
                      "1,000.00",
                      "Active",
                    ],
                  ],
                },
              },
            ],
          },
        ],
      },
    });
    const s = parseAisFile(json);
    expect(s.fyStartYear).toBe(2025);
    expect(s.skipped).toBe(1);
    expect(s.dividends).toEqual([
      expect.objectContaining({
        company: "ACME LIMITED",
        amount: 1200,
        reportedOn: "2026-05-29",
      }),
    ]);
    expect(s.dividends[0].date).toBeUndefined();
    expect(s.sales[0]).toEqual(
      expect.objectContaining({
        name: "INFOSYS LIMITED",
        isin: "INE009A01021",
        date: "2026-02-10",
        quantity: 1,
        consideration: 1500,
        cost: 1000,
        term: "Long term",
        reportedBy: "CENTRAL DEPOSITORY SERVICES(I) LIMITED",
      }),
    );
  });
});

describe("AIS sale actions", () => {
  const ISIN = "INE000S01017";
  const sampleCalc = (over: Partial<IndianCapitalGainCalculation> = {}) =>
    calc({
      assetId: "SAMPLEPUMP",
      assetName: "Sample Pumps Ltd",
      isin: ISIN,
      disposalDate: "2025-09-17",
      quantity: "13",
      salePricePerUnit: "211.3",
      proceeds: "2746.9",
      workings: { saleActivityId: "sell-7", accountId: "acc-1" } as never,
      ...over,
    });
  const aisSale = (over: Record<string, unknown> = {}) => ({
    code: "SFT-018",
    date: "2025-09-18",
    name: "SAMPLE PUMPS LIMITED",
    isin: ISIN,
    quantity: 13,
    consideration: 2746.9,
    ...over,
  });
  const rowsOf = (sales: ReturnType<typeof aisSale>[], calcs: IndianCapitalGainCalculation[]) =>
    reconcileAis(
      { dividends: [], skipped: 0, sales },
      summary({ calculations: calcs }),
    ).scrips.flatMap((s) => s.rows);

  it("offers AIS's price on the one sell when the sale value differs", () => {
    const [row] = rowsOf([aisSale({ consideration: 2795.0 })], [sampleCalc()]);
    expect(row.status).toBe("different");
    const advice = saleAdvice(row);
    expect(advice.keepApp).toBeUndefined();
    expect(advice.action).toEqual({
      kind: "use-ais",
      activityId: "sell-7",
      accountId: "acc-1",
      before: { quantity: 13, unitPrice: 211.3 },
      after: { quantity: 13, unitPrice: 215 },
    });
  });

  it("offers nothing for a matching sale, or when several sells make up the day", () => {
    expect(saleAdvice(rowsOf([aisSale()], [sampleCalc()])[0]).action.kind).toBe("none");
    const [row] = rowsOf(
      [aisSale({ quantity: 20, consideration: 4226 })],
      [
        sampleCalc({ quantity: "7", proceeds: "1479.1" }),
        sampleCalc({
          quantity: "6",
          proceeds: "1267.8",
          workings: { saleActivityId: "sell-8", accountId: "acc-1" } as never,
        }),
      ],
    );
    expect(row.status).toBe("different");
    expect(saleAdvice(row).action.kind).toBe("none");
  });

  it("offers to add a sale only AIS has, with AIS's figures", () => {
    const [row] = rowsOf([aisSale({ date: "2025-10-09" })], []);
    expect(row.status).toBe("ais-only");
    const { action, keepApp } = saleAdvice(row);
    expect(keepApp).toBeUndefined();
    expect(action).toMatchObject({
      kind: "add-sale",
      isin: ISIN,
      date: "2025-10-09",
      figures: { quantity: 13, unitPrice: 211.3 },
    });
  });

  it("points to the no-purchase flag instead of adding the sale twice", () => {
    const flag: SaleFlag = {
      kind: "missing-purchase",
      issueId: "issue-1",
      assetId: "OTHERID",
      isin: ISIN,
      saleDate: "2025-10-08",
    };
    const [row] = rowsOf([aisSale({ date: "2025-10-09" })], []);
    expect(saleAdvice(row, [flag]).action).toEqual({ kind: "flag", flag });
    // A flag on another day is another sale.
    expect(saleAdvice(row, [{ ...flag, saleDate: "2025-08-01" }]).action.kind).toBe("add-sale");
  });

  it("points a partly recorded sale to its flag, not to a bigger quantity", () => {
    const flag: SaleFlag = {
      kind: "transfer",
      issueId: "issue-2",
      assetId: "SAMPLEPUMP",
      saleDate: "2025-09-17",
    };
    const [row] = rowsOf([aisSale({ quantity: 21, consideration: 4437.3 })], [sampleCalc()]);
    expect(saleAdvice(row, [flag]).action).toEqual({ kind: "flag", flag });
  });

  it("says to keep the app's figures when AIS lists a sale whole and per lot", () => {
    const entries = [
      aisSale({ quantity: 13, consideration: 2746.9 }),
      aisSale({ quantity: 8, consideration: 1690.4 }),
      aisSale({ quantity: 5, consideration: 1056.5 }),
    ];
    expect(listedWholeAndPerLot(entries, 13)).toBe(true);
    // Without the app selling the largest entry, it is just a multi-lot sale.
    expect(listedWholeAndPerLot(entries, 26)).toBe(false);
    const rows = rowsOf(entries, [sampleCalc()]);
    expect(rows).toHaveLength(1);
    const advice = saleAdvice(rows[0]);
    expect(advice.action.kind).toBe("none");
    expect(advice.keepApp).toMatch(/twice/);
  });

  it("warns that an early-April sale likely belongs to the previous year", () => {
    const [row] = rowsOf([aisSale({ date: "2025-04-02" })], []);
    const advice = saleAdvice(row);
    expect(advice.action.kind).toBe("add-sale");
    expect(advice.keepApp).toMatch(/previous year/);
  });

  it("keeps the app's exact quantity when only the price differs", () => {
    const [row] = rowsOf(
      [aisSale({ date: "2025-09-17", quantity: 120.46, consideration: 25493.2 })],
      [sampleCalc({ quantity: "120.456", proceeds: "25453.2", salePricePerUnit: "211.3" })],
    );
    expect(row.status).toBe("different");
    const { action } = saleAdvice(row);
    expect(action.kind).toBe("use-ais");
    if (action.kind !== "use-ais") return;
    expect(action.after.quantity).toBe(120.456);
    expect(action.after.unitPrice).toBeCloseTo(25493.2 / 120.456, 3);
  });

  it("offers no edit when a different quantity is dated a day later", () => {
    const [row] = rowsOf([aisSale({ quantity: 7, consideration: 1479.1 })], [sampleCalc()]);
    expect(row.status).toBe("different");
    expect(saleAdvice(row).action.kind).toBe("none");
    expect(row.hints.join(" ")).toMatch(/another sale/);
  });

  it("calls AIS double only when its entries come in identical pairs", () => {
    const twice = rowsOf(
      [aisSale({ date: "2025-09-17" }), aisSale({ date: "2025-09-17" })],
      [sampleCalc()],
    )[0];
    expect(saleAdvice(twice).keepApp).toMatch(/twice/);
    // 13 + 13 from two different lines of 9 and 17: half the sale is missing.
    const halfImported = rowsOf(
      [
        aisSale({ date: "2025-09-17", quantity: 9, consideration: 1901.7 }),
        aisSale({ date: "2025-09-17", quantity: 17, consideration: 3592.1 }),
      ],
      [sampleCalc()],
    )[0];
    const advice = saleAdvice(halfImported);
    expect(advice.keepApp).toBeUndefined();
    expect(advice.action.kind).toBe("use-ais");
  });
});
