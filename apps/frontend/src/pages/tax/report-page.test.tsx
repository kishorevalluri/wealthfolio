import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { IndianReport, IndianTaxYearSummary } from "@/lib/types";
import { ReportView } from "./report-page";

let hidden = false;
vi.mock("@/hooks/use-balance-privacy", () => ({
  useBalancePrivacy: () => ({ isBalanceHidden: hidden }),
}));

const tax = {
  fyStartYear: 2025,
  stcgTotal: "4000",
  ltcgTotal: "0",
  sec112aExemptionApplied: "0",
  estimatedTotalTax: "832",
  calculations: [],
  warnings: [],
  otherSources: {
    dividendsGross: "1200",
    dividendsTds: "0",
    interestGross: "0",
    interestTds: "0",
    dividendsByPeriod: [],
    dividendsByAsset: [{ assetId: "INFY", name: "Infosys", gross: "1200", tds: "0" }],
  },
} as unknown as IndianTaxYearSummary;

const report: IndianReport = {
  fyStartYear: 2025,
  asOf: "2026-01-15",
  baseCurrency: "INR",
  holdings: [
    {
      accountId: "z",
      accountName: "Zerodha",
      assetId: "INFY",
      name: "Infosys",
      isin: "INE009A01021",
      kind: "Security",
      quantity: "10",
      cost: "10000",
      value: "15000",
      unrealisedGain: "5000",
      shortTermGain: "0",
      longTermGain: "5000",
      xirr: "0.2345",
      weight: "1",
    },
  ],
  totalCost: "10000",
  totalValue: "15000",
  totalUnrealisedGain: "5000",
  totalShortTermGain: "0",
  totalLongTermGain: "5000",
  xirr: "0.2345",
  tax,
};

describe("report page", () => {
  it("shows holdings with XIRR, the year's gains and dividends", () => {
    render(<ReportView report={report} />);
    expect(screen.getByText("Portfolio and tax report, FY 2025-26")).toBeInTheDocument();
    expect(screen.getByText("INE009A01021")).toBeInTheDocument();
    expect(screen.getAllByText("23.5%").length).toBeGreaterThan(0);
    expect(screen.getByText("No sales in this financial year.")).toBeInTheDocument();
    expect(screen.getAllByText("Infosys")).toHaveLength(2);
  });

  it("masks amounts when balances are hidden", () => {
    hidden = true;
    render(<ReportView report={report} />);
    expect(screen.queryByText(/15,000/)).not.toBeInTheDocument();
    hidden = false;
  });
});
