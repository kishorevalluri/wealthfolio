import { describe, expect, it } from "vitest";
import { transferActivities, transferFormError } from "./mark-transfer-dialog";

const values = {
  fromAccountId: "broker-a",
  toAccountId: "broker-b",
  quantity: "15",
  date: "2025-03-11",
};

describe("mark as transfer", () => {
  it("records a linked transfer out and transfer in of the same share", () => {
    const rows = transferActivities(
      values,
      { assetId: "SHARE-X", unitCost: "250.5" },
      () => "INR",
      "group-1",
    );
    expect(rows).toHaveLength(2);
    expect(rows[0]).toMatchObject({
      accountId: "broker-a",
      activityType: "TRANSFER_OUT",
      asset: { id: "SHARE-X" },
      quantity: "15",
      activityDate: "2025-03-11",
      sourceGroupId: "group-1",
      currency: "INR",
    });
    expect(rows[1]).toMatchObject({
      accountId: "broker-b",
      activityType: "TRANSFER_IN",
      sourceGroupId: "group-1",
      unitPrice: "250.5",
    });
    for (const row of rows) {
      expect(row.metadata).toEqual({
        flow: { is_external: false },
        transfer: { source: "wealthfolio", kind: "internal_securities" },
      });
    }
  });

  it("needs two different accounts, a quantity and a date", () => {
    expect(transferFormError(values)).toBeNull();
    expect(transferFormError({ ...values, fromAccountId: "" })).not.toBeNull();
    expect(transferFormError({ ...values, toAccountId: "broker-a" })).not.toBeNull();
    expect(transferFormError({ ...values, quantity: "0" })).not.toBeNull();
    expect(transferFormError({ ...values, date: "" })).not.toBeNull();
  });

  it("puts a sale flag's move before the sale", () => {
    expect(transferFormError(values, "2025-03-12")).toBeNull();
    expect(transferFormError({ ...values, date: "2025-03-12" }, "2025-03-12")).not.toBeNull();
    expect(transferFormError({ ...values, date: "2025-04-01" }, "2025-03-12")).not.toBeNull();
  });
});
