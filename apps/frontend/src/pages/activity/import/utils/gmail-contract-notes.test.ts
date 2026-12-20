import { describe, expect, it, vi } from "vitest";
import type { ParsedPdfResult } from "@/lib/types";

import {
  gmailAttachmentsToFiles,
  guessGmailBroker,
  isPdfPasswordError,
  parsePdfBatch,
  pdfPasswordVariants,
} from "./gmail-contract-notes";

const note = { statementType: "CONTRACT_NOTE" } as unknown as ParsedPdfResult;
const other = { statementType: "CDSL_CAS" } as unknown as ParsedPdfResult;
const file = (name: string) => new File(["x"], name, { type: "application/pdf" });

/** Fake parser: each file name maps to the lower-case password it opens with, or a result. */
function fakeParse(
  files: Record<string, { pw?: string; result?: ParsedPdfResult; fail?: string }>,
) {
  return vi.fn(async (f: File, password?: string) => {
    const spec = files[f.name];
    if (spec.fail) throw new Error(spec.fail);
    if (spec.pw && spec.pw !== password) throw new Error("Incorrect password");
    return spec.result ?? note;
  });
}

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

  it("finds the password case that opens each note", async () => {
    const parse = fakeParse({ "a.pdf": { pw: "abcde1234f" }, "b.pdf": { pw: "abcde1234f" } });
    const kept = await parsePdfBatch([file("a.pdf"), file("b.pdf")], "ABCDE1234F", parse, false);
    expect(kept).toHaveLength(2);
    // The second file starts with the case that worked.
    expect(parse.mock.calls.at(-1)?.[1]).toBe("abcde1234f");
  });

  it("leaves out unreadable and non-contract-note PDFs from a Gmail batch", async () => {
    const parse = fakeParse({
      "note.pdf": { pw: "pan" },
      "broken.pdf": { fail: "No text found" },
      "locked.pdf": { pw: "other" },
      "cas.pdf": { result: other },
    });
    const files = ["note.pdf", "broken.pdf", "locked.pdf", "cas.pdf"].map(file);
    const kept = await parsePdfBatch(files, "pan", parse, true);
    expect(kept.map((k) => k.fileName)).toEqual(["note.pdf"]);
  });

  it("still asks for the password first, and fails when it opens nothing", async () => {
    const parse = fakeParse({ "a.pdf": { pw: "pan" }, "b.pdf": { pw: "pan" } });
    await expect(
      parsePdfBatch([file("a.pdf"), file("b.pdf")], undefined, parse, true),
    ).rejects.toThrow("password");
    await expect(
      parsePdfBatch([file("a.pdf"), file("b.pdf")], "wrong", parse, true),
    ).rejects.toThrow("password");
  });

  it("fails a manual batch on the first bad file", async () => {
    const parse = fakeParse({ "a.pdf": {}, "b.pdf": { fail: "No text found" } });
    await expect(
      parsePdfBatch([file("a.pdf"), file("b.pdf")], undefined, parse, false),
    ).rejects.toThrow("No text found");
  });
});
