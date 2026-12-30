import { describe, expect, it } from "vitest";
import type { Quote } from "@/lib/types";
import { estimateDemergerCostShare } from "./demerger-cost-share";

const quote = (assetId: string, date: string, close: number): Quote => ({
  id: `${assetId}-${date}`,
  createdAt: date,
  dataSource: "TEST",
  timestamp: `${date}T00:00:00Z`,
  assetId,
  open: close,
  high: close,
  low: close,
  volume: 0,
  close,
  adjclose: close,
  currency: "INR",
});

describe("estimateDemergerCostShare", () => {
  const parent = [
    quote("parent", "2024-04-30", 1000),
    quote("parent", "2024-05-02", 750),
    quote("parent", "2024-05-20", 760),
  ];

  it("uses the first day both companies have a price on or after the demerger", () => {
    // The new shares list on 20 May: 50 x 520 against 100 x 760.
    const child = [quote("child", "2024-05-20", 520), quote("child", "2024-05-21", 530)];
    expect(estimateDemergerCostShare(parent, child, 100, 50, "2024-05-02")).toEqual({
      percent: 25.49,
      priceDate: "2024-05-20",
    });
  });

  it("ignores prices before the demerger and days without a parent price", () => {
    const child = [quote("child", "2024-04-30", 999), quote("child", "2024-05-02", 500)];
    expect(estimateDemergerCostShare(parent, child, 100, 50, "2024-05-02")).toEqual({
      percent: 25,
      priceDate: "2024-05-02",
    });
  });

  it("gives nothing without prices or units", () => {
    expect(estimateDemergerCostShare(parent, [], 100, 50, "2024-05-02")).toBeNull();
    expect(
      estimateDemergerCostShare(parent, [quote("child", "2024-05-20", 5)], 0, 50, "2024-05-02"),
    ).toBeNull();
  });

  it("skips restated or cost prices, other currencies and days long after", () => {
    const child = [quote("child", "2024-05-02", 500)];
    const yahooParent = parent.map((q) => ({ ...q, dataSource: "YAHOO" }));
    expect(estimateDemergerCostShare(yahooParent, child, 100, 50, "2024-05-02")).toBeNull();
    const costChild = child.map((q) => ({ ...q, dataSource: "COST" }));
    expect(estimateDemergerCostShare(parent, costChild, 100, 50, "2024-05-02")).toBeNull();
    const usdChild = child.map((q) => ({ ...q, currency: "USD" }));
    expect(estimateDemergerCostShare(parent, usdChild, 100, 50, "2024-05-02")).toBeNull();
    const late = [quote("child", "2024-07-15", 500)];
    const lateParent = [...parent, quote("parent", "2024-07-15", 750)];
    expect(estimateDemergerCostShare(lateParent, late, 100, 50, "2024-05-02")).toBeNull();
  });
});
