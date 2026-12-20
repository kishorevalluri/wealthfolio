import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { describe, expect, it, vi } from "vitest";
import type { IndianHarvestHolding, IndianHarvestPlan } from "@/lib/types";
import { HarvestPlanView, lossRows, turningLongTermRows } from "./harvest-card";

vi.mock("@/hooks/use-balance-privacy", () => ({
  useBalancePrivacy: () => ({ isBalanceHidden: false }),
}));
vi.mock("@/hooks/use-accounts", () => ({
  useAccounts: () => ({ accounts: [{ id: "zerodha", name: "Zerodha" }], isLoading: false }),
}));

const holding = (over: Partial<IndianHarvestHolding>): IndianHarvestHolding => ({
  accountId: "zerodha",
  assetId: "INFY",
  name: "Infosys",
  classification: "equity_listed",
  price: "1500",
  priceDate: "2027-01-10",
  quantity: "10",
  cost: "10000",
  value: "15000",
  shortTermGain: "0",
  longTermGain: "5000",
  fractional: false,
  turningLongTerm: [],
  lots: [],
  ...over,
});

const plan = (over: Partial<IndianHarvestPlan>): IndianHarvestPlan => ({
  fyStartYear: 2026,
  asOf: "2027-01-10",
  yearEnd: "2027-03-31",
  exemptionLimit: "125000",
  exemptionUsed: "25000",
  exemptionLeft: "100000",
  lossesAvailable: "0",
  gainRoom: "100000",
  taxableShortTermGain: "0",
  taxableLongTermGain: "0",
  gainPlan: [
    {
      accountId: "zerodha",
      assetId: "INFY",
      name: "Infosys",
      quantity: "10",
      value: "15000",
      longTermGain: "5000",
    },
  ],
  gainPlanTotal: "5000",
  holdings: [holding({})],
  warnings: [],
  ...over,
});

describe("harvest card", () => {
  it("lists the gain plan with account names and the days left", () => {
    render(
      <MemoryRouter>
        <HarvestPlanView plan={plan({})} />
      </MemoryRouter>,
    );
    expect(screen.getByText("80 days left")).toBeInTheDocument();
    expect(screen.getAllByText("Infosys").length).toBeGreaterThan(0);
    expect(screen.getByText("Zerodha")).toBeInTheDocument();
    expect(screen.getByText("None of your holdings is at a loss.")).toBeInTheDocument();
  });

  it("says the exemption is used up when there is no room", () => {
    render(
      <MemoryRouter>
        <HarvestPlanView plan={plan({ gainRoom: "0", exemptionLeft: "0", gainPlan: [] })} />
      </MemoryRouter>,
    );
    expect(screen.getByText(/exemption for this year is used up/)).toBeInTheDocument();
  });

  it("orders losses largest first and keeps only lots in gain that turn long-term", () => {
    const sale = (st: string, lt: string) => ({
      quantity: "1",
      value: "1",
      shortTermGain: st,
      longTermGain: lt,
    });
    const rows = lossRows([
      holding({ assetId: "A", lossSale: sale("-100", "0") }),
      holding({ assetId: "B", lossSale: sale("-50", "-200") }),
      holding({ assetId: "C" }),
    ]);
    expect(rows.map((h) => h.assetId)).toEqual(["B", "A"]);

    const lot = (id: string, gain: string, from: string) => ({
      lotId: id,
      openDate: "2026-02-01",
      quantity: "1",
      cost: "1",
      value: "1",
      gain,
      holdingPeriod: "short_term" as const,
      taxSection: "sec111a" as const,
      longTermFrom: from,
    });
    const turning = turningLongTermRows([
      holding({
        turningLongTerm: [
          lot("x", "10", "2027-03-02"),
          lot("y", "-5", "2027-02-01"),
          lot("z", "3", "2027-02-10"),
        ],
      }),
    ]);
    expect(turning.map((r) => r.lot.lotId)).toEqual(["z", "x"]);
  });
});
