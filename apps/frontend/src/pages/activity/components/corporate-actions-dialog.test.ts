import { describe, expect, it } from "vitest";
import { ActivityType } from "@/lib/constants";
import type { CorporateActionProposal } from "@/lib/types";
import {
  financialYearOf,
  proposalToActivities,
  proposalToActivity,
} from "./corporate-actions-dialog";

const base: CorporateActionProposal = {
  kind: "BONUS",
  accountId: "acc-1",
  accountName: "Broker",
  assetId: "asset-1",
  symbol: "EXAMPLE",
  subject: "Bonus 1:1",
  exDate: "2025-11-26",
  recordDate: "2025-11-26",
  activityDate: "2025-11-26",
  heldQuantity: "17",
  bonusQuantity: "17",
};

describe("NSE corporate action proposals as activities", () => {
  it("adds a bonus as a buy at a price of 0", () => {
    expect(proposalToActivity(base)).toMatchObject({
      accountId: "acc-1",
      activityType: ActivityType.BUY,
      activityDate: "2025-11-26",
      asset: { id: "asset-1" },
      quantity: "17",
      unitPrice: "0",
      amount: "0",
    });
  });

  it("adds a split with its ratio as the amount", () => {
    const split = proposalToActivity({
      ...base,
      kind: "SPLIT",
      subject: "Face Value Split - From Rs 10/- To Rs 2/-",
      bonusQuantity: null,
      splitRatio: "5",
    });
    expect(split).toMatchObject({ activityType: ActivityType.SPLIT, amount: "5" });
    expect(split?.quantity).toBeUndefined();
  });

  it("adds a dividend with its amount before TDS", () => {
    const dividend = proposalToActivity({
      ...base,
      kind: "DIVIDEND",
      subject: "Final Dividend - Rs 90 Per Share",
      bonusQuantity: null,
      dividendPerShare: "90",
      dividendAmount: "1530",
    });
    expect(dividend).toMatchObject({
      activityType: ActivityType.DIVIDEND,
      amount: "1530",
      currency: "INR",
    });
    expect(dividend?.quantity).toBeUndefined();
  });

  it("reads the Indian financial year a date falls in", () => {
    expect(financialYearOf(new Date(2026, 2, 31))).toBe(2025);
    expect(financialYearOf(new Date(2026, 3, 1))).toBe(2026);
  });

  it("adds nothing for an action that needs review", () => {
    expect(proposalToActivity({ ...base, kind: "REVIEW", bonusQuantity: null })).toBeNull();
  });
});

describe("merger proposals as activities", () => {
  const merger: CorporateActionProposal = {
    ...base,
    kind: "MERGER",
    assetId: "hdfc",
    symbol: "HDFC",
    subject: "Merged into HDFC Bank Ltd: 42 for every 25 shares",
    exDate: "2023-07-13",
    recordDate: "2023-07-13",
    activityDate: "2023-07-13",
    heldQuantity: "15",
    bonusQuantity: null,
    toSymbol: "HDFCBANK",
    toName: "HDFC Bank Ltd",
    toQuantity: "25",
    cashFraction: "0.2",
  };

  it("adds a conversion out of the old share and into the new one", () => {
    const rows = proposalToActivities(merger);
    expect(rows).toHaveLength(2);
    const [out, into] = rows;
    expect(out).toMatchObject({
      activityType: ActivityType.ADJUSTMENT,
      subtype: "CONVERSION_OUT",
      quantity: "15",
      asset: { id: "hdfc" },
      activityDate: "2023-07-13",
    });
    expect(into).toMatchObject({
      activityType: ActivityType.ADJUSTMENT,
      subtype: "CONVERSION_IN",
      quantity: "25",
      asset: { symbol: "HDFCBANK", exchangeMic: "XNSE", quoteCcy: "INR", instrumentType: "EQUITY" },
    });
    expect(out.sourceGroupId).toBeTruthy();
    expect(out.sourceGroupId).toBe(into.sourceGroupId);
    expect(out.comment).toContain("0.2 share");
  });

  it("uses the existing asset of the new company", () => {
    const [, into] = proposalToActivities({ ...merger, toAssetId: "bank" });
    expect(into.asset).toEqual({ id: "bank" });
  });

  it("still adds nothing for a review proposal", () => {
    expect(proposalToActivities({ ...base, kind: "REVIEW" })).toEqual([]);
  });
});
