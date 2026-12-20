import type { GmailAttachment, GmailBroker } from "@/adapters";

export const GMAIL_BROKERS: { id: GmailBroker; label: string }[] = [
  { id: "zerodha", label: "Zerodha" },
  { id: "upstox", label: "Upstox" },
  { id: "dhan", label: "Dhan" },
];

/** The broker named in an account's name, if any ("Zerodha - Kishore" → zerodha). */
export function guessGmailBroker(accountName: string | null | undefined): GmailBroker | null {
  const name = (accountName ?? "").toLowerCase();
  return GMAIL_BROKERS.find(({ id }) => name.includes(id))?.id ?? null;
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
