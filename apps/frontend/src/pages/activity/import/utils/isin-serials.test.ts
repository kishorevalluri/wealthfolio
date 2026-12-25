import { describe, expect, it } from "vitest";

import { alignIsinSerials } from "./isin-serials";

// Made-up issuer INE000X01: a split renumbers only the serial.
const OLD = "INE000X01012";
const NEW = "INE000X01020";

const trade = (isin: string, symbol = isin) => ({
  activityType: "BUY",
  candidate: { key: symbol, accountId: "a", symbol, isin },
});

describe("alignIsinSerials", () => {
  it("looks up a share under its newest ISIN", () => {
    const [first, second] = alignIsinSerials(
      [trade(OLD), trade(NEW, "ACME")],
      [],
    );
    expect(first).toMatchObject({ key: OLD, symbol: NEW, isin: NEW });
    expect(second).toMatchObject({ key: "ACME", symbol: "ACME", isin: NEW });
  });

  it("uses the ISIN of the share already in the portfolio", () => {
    const [only] = alignIsinSerials([trade(OLD)], [NEW]);
    expect(only.isin).toBe(NEW);
  });

  it("leaves an issuer with a conversion row alone, as it needs two assets", () => {
    const conversion = {
      activityType: "ADJUSTMENT",
      subtype: "CONVERSION_IN",
      candidate: { key: NEW, accountId: "a", symbol: NEW, isin: NEW },
    };
    const result = alignIsinSerials([trade(OLD), conversion], []);
    expect(result.map((c) => c.isin)).toEqual([OLD, NEW]);
  });

  it("leaves funds and other issuers alone", () => {
    const fund = "INF000X01012";
    const other = "INE000Y01018";
    const result = alignIsinSerials([trade(fund), trade(other)], [NEW]);
    expect(result.map((c) => c.isin)).toEqual([fund, other]);
  });
});
