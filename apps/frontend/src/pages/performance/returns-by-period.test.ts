import { describe, expect, it } from "vitest";
import { periodReturns } from "./returns-by-period";

const s = (points: [string, number][]) => points.map(([date, value]) => ({ date, value }));

describe("periodReturns", () => {
  it("chains each month from the previous month's last value", () => {
    const r = periodReturns(
      s([
        ["2026-01-01", 0],
        ["2026-01-31", 0.1],
        ["2026-02-15", 0.21],
        ["2026-02-28", 0.155],
      ]),
      "month",
    );
    expect(r.map((x) => x.key)).toEqual(["2026-02", "2026-01"]);
    expect(r[1].value).toBeCloseTo(0.1);
    // 1.155 / 1.1 - 1 = 5%
    expect(r[0].value).toBeCloseTo(0.05);
  });

  it("groups Indian financial years from April to March", () => {
    const r = periodReturns(
      s([
        ["2025-03-31", 0],
        ["2025-04-01", 0.01],
        ["2026-03-31", 0.2],
        ["2026-04-01", 0.32],
      ]),
      "financialYear",
    );
    expect(r.map((x) => x.label)).toEqual(["FY 2026-27", "FY 2025-26"]);
    expect(r[1].value).toBeCloseTo(0.2);
    expect(r[0].value).toBeCloseTo(0.1);
  });

  it("labels quarters and needs two points", () => {
    expect(periodReturns(s([["2026-01-01", 0]]), "quarter")).toEqual([]);
    const r = periodReturns(
      s([
        ["2026-03-31", 0],
        ["2026-06-30", 0.1],
      ]),
      "quarter",
    );
    expect(r.map((x) => x.label)).toEqual(["Q2 2026"]);
    expect(r[0].value).toBeCloseTo(0.1);
  });
});
