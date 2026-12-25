import { describe, expect, it } from "vitest";

import { alignIsinSerials, skipRecordedSplits } from "./isin-serials";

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

describe("skipRecordedSplits", () => {
  const leg = (
    subtype: string,
    isin: string,
  ): { subtype: string; isin: string; sourceGroupId: string; status?: string; skipReason?: string } => ({
    subtype,
    isin,
    sourceGroupId: "g",
  });
  const split = [leg("CONVERSION_OUT", OLD), leg("CONVERSION_IN", NEW)];

  it("skips a split the portfolio already holds under the new ISIN", () => {
    const result = skipRecordedSplits(split, [NEW], "why");
    expect(result.map((d) => [d.status, d.skipReason])).toEqual([
      ["skipped", "why"],
      ["skipped", "why"],
    ]);
  });

  it("keeps a split for an account whose earlier trades don't include it yet", () => {
    const row = (subtype: string, isin: string, activityDate: string, accountId: string) => ({
      ...leg(subtype, isin),
      activityDate,
      accountId,
    });
    const file = [
      { ...row("", OLD, "2023-01-05", "second"), sourceGroupId: undefined },
      row("CONVERSION_OUT", OLD, "2024-01-05", "second"),
      row("CONVERSION_IN", NEW, "2024-01-05", "second"),
    ];
    // Only another account traded the share under the new ISIN.
    expect(skipRecordedSplits(file, [NEW], "why", new Set([`first|${NEW}`]))).toEqual(file);
    // This account already has it on that asset: the file repeats its history.
    const recorded = skipRecordedSplits(file, [NEW], "why", new Set([`second|${NEW}`]));
    expect(recorded.map((d) => d.status)).toEqual([undefined, "skipped", "skipped"]);
  });

  it("keeps a split the portfolio does not have yet", () => {
    expect(skipRecordedSplits(split, [], "why")).toEqual(split);
    expect(skipRecordedSplits(split, [OLD], "why")).toEqual(split);
    // Imported before: each ISIN is its own asset, and duplicates are found later.
    expect(skipRecordedSplits(split, [OLD, NEW], "why")).toEqual(split);
  });
});
