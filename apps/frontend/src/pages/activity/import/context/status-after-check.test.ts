import { describe, expect, it } from "vitest";
import { statusAfterCheck } from "./import-context";

const missingPrice = { unitPrice: ["Unit price must be greater than 0"] };

describe("statusAfterCheck", () => {
  it("shows a priceless duplicate as a duplicate", () => {
    expect(
      statusAfterCheck({
        errors: missingPrice,
        isDuplicate: true,
        hasWarnings: true,
        forceImport: false,
      }),
    ).toBe("duplicate");
  });

  it("keeps the error when the duplicate is forced in or the row is new", () => {
    expect(
      statusAfterCheck({
        errors: missingPrice,
        isDuplicate: true,
        hasWarnings: true,
        forceImport: true,
      }),
    ).toBe("error");
    expect(
      statusAfterCheck({
        errors: missingPrice,
        isDuplicate: false,
        hasWarnings: false,
        forceImport: false,
      }),
    ).toBe("error");
  });

  it("keeps other errors on a duplicate", () => {
    expect(
      statusAfterCheck({
        errors: { ...missingPrice, quantity: ["Quantity is required"] },
        isDuplicate: true,
        hasWarnings: false,
        forceImport: false,
      }),
    ).toBe("error");
  });

  it("gives warning or valid when there are no errors", () => {
    expect(
      statusAfterCheck({ errors: {}, isDuplicate: false, hasWarnings: true, forceImport: false }),
    ).toBe("warning");
    expect(
      statusAfterCheck({ errors: {}, isDuplicate: false, hasWarnings: false, forceImport: false }),
    ).toBe("valid");
    expect(
      statusAfterCheck({ errors: {}, isDuplicate: true, hasWarnings: false, forceImport: false }),
    ).toBe("duplicate");
  });
});
