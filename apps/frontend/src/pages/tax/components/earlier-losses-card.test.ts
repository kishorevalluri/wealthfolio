import { describe, expect, it } from "vitest";
import { lossesFromDraft, lossYearsForReturn } from "./earlier-losses-card";

describe("earlier-year losses form", () => {
  it("offers the return's year and the seven before it", () => {
    expect(lossYearsForReturn(2024)).toEqual([2024, 2023, 2022, 2021, 2020, 2019, 2018, 2017]);
  });

  it("keeps the years with an amount, oldest first, without commas", () => {
    const { losses, error } = lossesFromDraft(2024, {
      2024: { shortTerm: "1,250", longTerm: "" },
      2019: { shortTerm: "", longTerm: "300.5" },
      2021: { shortTerm: "0", longTerm: "0" },
    });
    expect(error).toBeUndefined();
    expect(losses).toEqual([
      { lossFyStartYear: 2019, shortTerm: "0", longTerm: "300.5" },
      { lossFyStartYear: 2024, shortTerm: "1250", longTerm: "0" },
    ]);
  });

  it("ignores years outside the eight a return can carry", () => {
    const { losses } = lossesFromDraft(2024, { 2015: { shortTerm: "10", longTerm: "" } });
    expect(losses).toEqual([]);
  });

  it("rejects negative or non-numeric amounts", () => {
    expect(lossesFromDraft(2024, { 2023: { shortTerm: "-5", longTerm: "" } }).error).toMatch(
      /positive/,
    );
    expect(lossesFromDraft(2024, { 2023: { shortTerm: "abc", longTerm: "" } }).error).toMatch(
      /numbers/,
    );
  });
});
