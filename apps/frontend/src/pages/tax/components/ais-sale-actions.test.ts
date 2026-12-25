import { describe, expect, it } from "vitest";
import type { ActivityDetails, HealthIssue } from "@/lib/types";
import {
  addSaleActivities,
  addSaleFormError,
  aisValuesUpdate,
  possiblySameSales,
  saleFlagsFromIssues,
} from "./ais-sale-actions";

describe("AIS sale actions", () => {
  it("changes only the quantity and price of the sell", () => {
    const activity = {
      id: "sell-7",
      accountId: "acc-1",
      activityType: "SELL",
      subtype: null,
      date: new Date("2025-09-17T00:00:00Z"),
      currency: "INR",
      quantity: "13",
      unitPrice: "211.3",
      fee: "17.4",
      comment: "keep me",
    } as unknown as ActivityDetails;
    const update = aisValuesUpdate(activity, { quantity: 13, unitPrice: 215 });
    expect(update).toEqual({
      id: "sell-7",
      accountId: "acc-1",
      activityType: "SELL",
      subtype: undefined,
      activityDate: "2025-09-17T00:00:00.000Z",
      currency: "INR",
      quantity: "13",
      unitPrice: "215",
    });
    // Left out, so the server keeps the charges and note.
    expect("fee" in update).toBe(false);
    expect("comment" in update).toBe(false);
  });

  it("adds the sale and the money taken out after it", () => {
    const values = {
      accountId: "acc-1",
      quantity: "13",
      price: "211.3",
      fee: "9.9",
      date: "2025-10-09",
    };
    expect(addSaleFormError(values, null)).toMatch(/share/);
    expect(addSaleFormError({ ...values, accountId: "" }, { id: "a" })).toMatch(/account/);
    expect(addSaleFormError(values, { id: "a" })).toBeNull();
    const rows = addSaleActivities(values, { id: "a" }, "INR");
    expect(rows.map((r) => r.activityType)).toEqual(["SELL", "WITHDRAWAL"]);
    expect(rows[1].amount).toBe("2737.00");
  });

  it("reads sale flags from Health issues", () => {
    const issues = [
      {
        id: "i1",
        code: "missing_purchase",
        fixAction: {
          id: "add_missing_purchase",
          payload: { assetId: "A", isin: "INE000S01017", saleDate: "2025-10-08" },
        },
      },
      {
        id: "i2",
        code: "possible_own_transfer",
        fixAction: {
          id: "mark_own_transfer",
          payload: { kind: "statement", assetId: "B", saleDate: null },
        },
      },
      {
        id: "i3",
        code: "possible_own_transfer",
        fixAction: {
          id: "mark_own_transfer",
          payload: { kind: "sale", assetId: "C", isin: "INE000T01015", saleDate: "2025-11-03" },
        },
      },
    ] as unknown as HealthIssue[];
    expect(saleFlagsFromIssues(issues)).toEqual([
      {
        kind: "missing-purchase",
        issueId: "i1",
        assetId: "A",
        isin: "INE000S01017",
        saleDate: "2025-10-08",
      },
      {
        kind: "transfer",
        issueId: "i3",
        assetId: "C",
        isin: "INE000T01015",
        saleDate: "2025-11-03",
      },
    ]);
  });

  it("finds sells already in the app that may be the AIS sale", () => {
    const sells = [
      { id: "s1", assetId: "SEC:SMPL:XNSE", assetName: "Sample Pumps Ltd", assetSymbol: "SMPL" },
      { id: "s2", assetId: "SEC:OTHR:XNSE", assetName: "Other Gears Ltd", assetSymbol: "OTHR" },
    ] as unknown as ActivityDetails[];
    expect(
      possiblySameSales(sells, { name: "SAMPLE PUMPS LIMITED", assetId: undefined }).map(
        (a) => a.id,
      ),
    ).toEqual(["s1"]);
    expect(
      possiblySameSales(sells, { name: "anything", assetId: "SEC:OTHR:XNSE" }).map((a) => a.id),
    ).toEqual(["s2"]);
  });
});
