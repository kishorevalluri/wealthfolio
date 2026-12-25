import { describe, expect, it } from "vitest";
import { purchaseActivities, purchaseFormError, purchaseFormWarning } from "./add-purchase-dialog";

const payload = { accountId: "broker-a", assetId: "SHARE-X" };
const values = {
  source: "market" as const,
  quantity: "6",
  price: "100",
  fee: "4",
  date: "2025-03-11",
};

describe("add the purchase", () => {
  it("records a market purchase with the money that paid for it", () => {
    const rows = purchaseActivities(values, payload, "INR");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toMatchObject({
      accountId: "broker-a",
      activityType: "BUY",
      asset: { id: "SHARE-X" },
      quantity: "6",
      unitPrice: "100",
      fee: "4",
      activityDate: "2025-03-11",
      currency: "INR",
    });
    expect(rows[1]).toMatchObject({ activityType: "DEPOSIT", amount: "604.00" });
  });

  it("records ESOP or gifted shares as arriving at their cost, with no money", () => {
    const rows = purchaseActivities({ ...values, source: "outside" }, payload, "INR");
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({
      activityType: "TRANSFER_IN",
      unitPrice: "100",
      metadata: { flow: { is_external: true } },
    });
  });

  it("needs shares, a price and a date on or before the sale", () => {
    expect(purchaseFormError(values, "2025-03-12")).toBeNull();
    expect(purchaseFormError({ ...values, price: "" }, "2025-03-12")).not.toBeNull();
    expect(purchaseFormError({ ...values, quantity: "0" }, "2025-03-12")).not.toBeNull();
    expect(purchaseFormError({ ...values, date: "2025-03-13" }, "2025-03-12")).not.toBeNull();
  });

  it("warns that a purchase on the sale day counts as intraday", () => {
    expect(purchaseFormWarning(values, "2025-03-12")).toBeNull();
    expect(purchaseFormWarning({ ...values, date: "2025-03-12" }, "2025-03-12")).toMatch(
      /intraday/,
    );
    expect(
      purchaseFormWarning({ ...values, source: "outside", date: "2025-03-12" }, "2025-03-12"),
    ).toMatch(/allotment/);
  });
});
