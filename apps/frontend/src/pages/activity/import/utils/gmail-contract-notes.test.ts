import { describe, expect, it } from "vitest";

import {
  gmailAttachmentsToFiles,
  guessGmailBroker,
  isPdfPasswordError,
  pdfPasswordVariants,
} from "./gmail-contract-notes";

describe("gmail contract notes", () => {
  it("guesses the broker from the account name", () => {
    expect(guessGmailBroker("Zerodha - Main")).toBe("zerodha");
    expect(guessGmailBroker("my upstox")).toBe("upstox");
    expect(guessGmailBroker("HDFC Bank")).toBeNull();
    expect(guessGmailBroker(undefined)).toBeNull();
  });

  it("turns attachments into PDF files with unique names", async () => {
    const content = btoa("%PDF-1.4 test");
    const files = gmailAttachmentsToFiles([
      { filename: "CN.pdf", subject: null, receivedAt: null, contentBase64: content },
      { filename: "CN.pdf", subject: null, receivedAt: null, contentBase64: content },
    ]);
    expect(files.map((f) => f.name)).toEqual(["CN.pdf", "CN-1.pdf"]);
    expect(files[0].type).toBe("application/pdf");
    expect(await files[1].text()).toBe("%PDF-1.4 test");
  });

  it("tries the password as typed, then lower and upper case", () => {
    expect(pdfPasswordVariants("AbcDE1234F")).toEqual(["AbcDE1234F", "abcde1234f", "ABCDE1234F"]);
    expect(pdfPasswordVariants("abcde1234f")).toEqual(["abcde1234f", "ABCDE1234F"]);
    expect(pdfPasswordVariants(undefined)).toEqual([undefined]);
  });

  it("recognises password errors", () => {
    expect(isPdfPasswordError("PDF is encrypted")).toBe(true);
    expect(isPdfPasswordError("Incorrect password")).toBe(true);
    expect(isPdfPasswordError("No table found")).toBe(false);
  });
});
