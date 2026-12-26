import { describe, expect, it } from "vitest";
import { dropIssue } from "./import-context";

describe("dropIssue", () => {
  it("removes a stale local error once it no longer applies", () => {
    const { errors, localErrorMessages } = dropIssue(
      { currency: ["Currency is required"], unitPrice: ["Unit price must be greater than 0"] },
      {
        currency: [
          {
            key: "activity:validation.currency_is_required",
            originalMessage: "Currency is required",
          },
        ],
      },
      "currency",
      "Currency is required",
    );
    expect(errors).toEqual({ unitPrice: ["Unit price must be greater than 0"] });
    expect(localErrorMessages).toEqual({});
  });

  it("keeps other messages on the field", () => {
    const { errors } = dropIssue(
      { currency: ["Currency is required", "Unsupported currency"] },
      undefined,
      "currency",
      "Currency is required",
    );
    expect(errors).toEqual({ currency: ["Unsupported currency"] });
  });
});
