import { describe, expect, it } from "vitest";
import { ActivityType } from "@/lib/constants";
import type { ActivityImport } from "@/lib/types";
import { buildFundingActivities, shouldOfferFunding, tradeCashEffect } from "./funding-activities";

const labels = { deposit: "Money in (added)", withdrawal: "Money out (added)" };

function row(overrides: Partial<ActivityImport>): ActivityImport {
  return {
    accountId: "acc-1",
    activityType: ActivityType.BUY,
    date: "2024-03-01",
    symbol: "TESTFUND",
    currency: "INR",
    isValid: true,
    isDraft: false,
    forceImport: false,
    ...overrides,
  };
}

describe("tradeCashEffect", () => {
  it("uses the amount as the final cash of a trade", () => {
    expect(tradeCashEffect(row({ amount: 1000, quantity: 9.99, unitPrice: 100, fee: 1 }))).toBe(
      -1000,
    );
    expect(tradeCashEffect(row({ activityType: ActivityType.SELL, amount: "1500.5" }))).toBe(
      1500.5,
    );
  });

  it("treats an amount equal to quantity x price as the value before charges", () => {
    expect(tradeCashEffect(row({ amount: 500, quantity: 10, unitPrice: 50, fee: 0.25 }))).toBe(
      -500.25,
    );
    expect(
      tradeCashEffect(
        row({
          activityType: ActivityType.SELL,
          amount: 500,
          quantity: 10,
          unitPrice: 50,
          fee: 2,
        }),
      ),
    ).toBe(498);
  });

  it("adds charges to a purchase and takes them off a sale when there is no amount", () => {
    expect(tradeCashEffect(row({ quantity: 10, unitPrice: 50, fee: 2, tax: 1 }))).toBe(-503);
    expect(
      tradeCashEffect(
        row({
          activityType: ActivityType.SELL,
          quantity: 10,
          unitPrice: 50,
          fee: 2,
          tax: 1,
        }),
      ),
    ).toBe(497);
  });

  it("ignores rows that are not trades or have no figures", () => {
    expect(tradeCashEffect(row({ activityType: ActivityType.DIVIDEND, amount: 10 }))).toBeNull();
    expect(tradeCashEffect(row({ quantity: 5 }))).toBeNull();
  });
});

describe("shouldOfferFunding", () => {
  it("offers it for trades without any cash movement", () => {
    expect(shouldOfferFunding([row({ amount: 100 })])).toBe(true);
  });

  it("leaves a file with its own deposits or cash transfers alone", () => {
    expect(
      shouldOfferFunding([
        row({ amount: 100 }),
        row({ activityType: ActivityType.DEPOSIT, symbol: "", amount: 100 }),
      ]),
    ).toBe(false);
    expect(
      shouldOfferFunding([
        row({ amount: 100 }),
        row({
          activityType: ActivityType.TRANSFER_IN,
          symbol: "",
          amount: 100,
        }),
      ]),
    ).toBe(false);
  });

  it("still offers it when shares, not money, are transferred", () => {
    expect(
      shouldOfferFunding([
        row({ amount: 100 }),
        row({
          activityType: ActivityType.TRANSFER_IN,
          quantity: 5,
          unitPrice: 20,
        }),
      ]),
    ).toBe(true);
  });

  it("does not offer it without trades", () => {
    expect(shouldOfferFunding([row({ activityType: ActivityType.DIVIDEND, amount: 5 })])).toBe(
      false,
    );
  });
});

describe("buildFundingActivities", () => {
  it("adds one deposit for a day's purchases and one withdrawal for a day's sales", () => {
    const funding = buildFundingActivities(
      [
        row({ date: "2024-03-01", amount: 1000 }),
        row({
          date: "2024-03-01T10:15:00Z",
          amount: 500.25,
          symbol: "OTHERFUND",
        }),
        row({
          date: "2024-04-02",
          activityType: ActivityType.SELL,
          amount: 800,
        }),
      ],
      labels,
      3,
      "UTC",
    );

    expect(funding).toEqual([
      expect.objectContaining({
        accountId: "acc-1",
        activityType: ActivityType.DEPOSIT,
        date: "2024-03-01",
        symbol: "",
        amount: 1500.25,
        currency: "INR",
        comment: labels.deposit,
        isValid: true,
        lineNumber: 4,
      }),
      expect.objectContaining({
        activityType: ActivityType.WITHDRAWAL,
        date: "2024-04-02",
        amount: 800,
        comment: labels.withdrawal,
        lineNumber: 5,
      }),
    ]);
  });

  it("nets a day's purchases and sales, and adds nothing when they cancel out", () => {
    const funding = buildFundingActivities(
      [
        row({ amount: 1000 }),
        row({ activityType: ActivityType.SELL, amount: 400 }),
        row({ date: "2024-03-02", amount: 300 }),
        row({
          date: "2024-03-02",
          activityType: ActivityType.SELL,
          amount: 300,
        }),
      ],
      labels,
      0,
      "UTC",
    );

    expect(funding).toHaveLength(1);
    expect(funding[0]).toMatchObject({
      activityType: ActivityType.DEPOSIT,
      amount: 600,
    });
  });

  it("keeps accounts and currencies apart", () => {
    const funding = buildFundingActivities(
      [
        row({ amount: 100 }),
        row({ accountId: "acc-2", amount: 200 }),
        row({ currency: "USD", amount: 300 }),
      ],
      labels,
      0,
      "UTC",
    );

    expect(funding.map((f) => [f.accountId, f.currency, f.amount])).toEqual([
      ["acc-1", "INR", 100],
      ["acc-2", "INR", 200],
      ["acc-1", "USD", 300],
    ]);
  });

  it("puts each trade on its day in the app's time zone", () => {
    // Midnight in India on 22 Dec is the evening of 21 Dec in UTC.
    const funding = buildFundingActivities(
      [
        row({ date: "2022-12-21T04:35:33.000Z", amount: 1000 }),
        row({ date: "2022-12-21T18:30:00.000Z", activityType: ActivityType.SELL, amount: 400 }),
      ],
      labels,
      0,
      "Asia/Kolkata",
    );

    expect(funding.map((f) => [f.activityType, f.amount])).toEqual([
      [ActivityType.DEPOSIT, 1000],
      [ActivityType.WITHDRAWAL, 400],
    ]);
  });

  it("totals in whole paise so many small rows add up exactly", () => {
    const rows = Array.from({ length: 10 }, () => row({ amount: 0.1 }));
    expect(buildFundingActivities(rows, labels, 0, "UTC")[0]?.amount).toBe(1);
  });
});
