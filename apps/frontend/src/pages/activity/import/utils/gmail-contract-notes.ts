import type { GmailAttachment, GmailBroker } from "@/adapters";
import type { ParsedPdfResult, StatementType } from "@/lib/types";

import { NotAllContractNotesError } from "./contract-notes";

export const GMAIL_BROKERS: { id: GmailBroker; label: string }[] = [
  { id: "zerodha", label: "Zerodha" },
  { id: "upstox", label: "Upstox" },
  { id: "dhan", label: "Dhan" },
  { id: "nps", label: "NPS statements" },
];

/** The broker named in an account's name, if any ("Zerodha - Kishore" → zerodha). */
export function guessGmailBroker(accountName: string | null | undefined): GmailBroker | null {
  const name = (accountName ?? "").toLowerCase();
  if (/\bnps\b|pension/.test(name)) return "nps";
  return GMAIL_BROKERS.find(({ id }) => name.includes(id))?.id ?? null;
}

/** What a Gmail fetch brings in: contract notes, or the CRA's NPS statements. */
export function gmailStatementType(broker: GmailBroker): StatementType {
  return broker === "nps" ? "NPS_STATEMENT" : "CONTRACT_NOTE";
}

/** Mail attachments as files for the usual PDF import; same names get a suffix. */
export function gmailAttachmentsToFiles(attachments: GmailAttachment[]): File[] {
  const seen = new Map<string, number>();
  return attachments.map((attachment) => {
    const binary = atob(attachment.contentBase64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    const count = seen.get(attachment.filename) ?? 0;
    seen.set(attachment.filename, count + 1);
    const name =
      count === 0 ? attachment.filename : attachment.filename.replace(/(\.pdf)?$/i, `-${count}$1`);
    return new File([bytes], name, { type: "application/pdf" });
  });
}

/**
 * Passwords to try for a contract note: as typed, then all lower case and all
 * upper case. Brokers differ on the case of the PAN (Upstox uses lower case).
 */
export function pdfPasswordVariants(password: string | undefined): (string | undefined)[] {
  if (!password) return [password];
  return [...new Set([password, password.toLowerCase(), password.toUpperCase()])];
}

export function isPdfPasswordError(message: string): boolean {
  const msg = message.toLowerCase();
  return msg.includes("encrypted") || msg.includes("password") || msg.includes("decrypt");
}

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function toError(err: unknown): Error {
  return err instanceof Error ? err : new Error(messageOf(err));
}

/**
 * Parse several PDFs with one password (tried in each case). Without
 * `skipOtherPdfs` the first failure is thrown. With it (mails from Gmail), a
 * PDF that fails or isn't of the `expected` type (contract notes, or NPS
 * statements) is left out; it throws only when no password was given yet (so
 * the user is asked once) or none of that type is left (a password error
 * first, as the password is most likely wrong).
 */
export async function parsePdfBatch(
  files: File[],
  password: string | undefined,
  parse: (file: File, password?: string) => Promise<ParsedPdfResult>,
  skipOtherPdfs: boolean,
  expected: StatementType = "CONTRACT_NOTE",
): Promise<{ fileName: string; result: ParsedPdfResult }[]> {
  let variants = pdfPasswordVariants(password);
  const results: { fileName: string; result: ParsedPdfResult }[] = [];
  let skippedPasswordError: unknown = null;
  for (const file of files) {
    let lastError: unknown = null;
    let parsed: ParsedPdfResult | null = null;
    for (const variant of variants) {
      try {
        parsed = await parse(file, variant);
        // Keep the case that worked first for the next files.
        variants = [variant, ...variants.filter((v) => v !== variant)];
        break;
      } catch (err) {
        lastError = err;
        if (!isPdfPasswordError(messageOf(err))) break;
      }
    }
    if (parsed) {
      results.push({ fileName: file.name, result: parsed });
      continue;
    }
    const passwordProblem = isPdfPasswordError(messageOf(lastError));
    if (!skipOtherPdfs || (passwordProblem && !password)) throw toError(lastError);
    if (passwordProblem) skippedPasswordError ??= lastError;
  }
  if (!skipOtherPdfs) return results;
  const kept = results.filter(({ result }) => result.statementType === expected);
  if (kept.length === 0) {
    if (skippedPasswordError) throw toError(skippedPasswordError);
    throw new NotAllContractNotesError(results[0]?.fileName ?? files[0]?.name ?? "");
  }
  return kept;
}
