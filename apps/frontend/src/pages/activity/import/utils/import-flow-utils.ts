import type { ParseConfig } from "../context";

export function mergeDetectedParseConfig(
  currentConfig: ParseConfig,
  detectedConfig?: Partial<ParseConfig>,
): ParseConfig {
  return {
    ...currentConfig,
    ...(detectedConfig ?? {}),
    // The parser reports the delimiter it used for this file. Keep the requested one so
    // "auto" still detects the delimiter of the next file.
    delimiter: currentConfig.delimiter,
  };
}

export function shouldUseSavedHoldingsMapping(suppressLinkedTemplate: boolean): boolean {
  return !suppressLinkedTemplate;
}

/** CSV files found to be statements the backend reads (NPS statements). */
const statementCsvFiles = new WeakSet<File>();

/** Marks a file found by {@link isNpsStatementCsv} as a statement. */
export function markStatementFile(file: File): void {
  statementCsvFiles.add(file);
}

/**
 * PDF statements, Excel reports and NPS statement CSVs are parsed by the
 * backend, not as CSV.
 */
export function isStatementFile(file: File | string | null | undefined): boolean {
  if (!file) return false;
  if (typeof file !== "string" && statementCsvFiles.has(file)) return true;
  const name = typeof file === "string" ? file : file.name;
  return /\.(pdf|xlsx|xls|ods)$/i.test(name);
}

/** Whether a CSV file is the CRA's yearly NPS transaction statement. */
export async function isNpsStatementCsv(file: File): Promise<boolean> {
  if (!/\.(csv|txt)$/i.test(file.name)) return false;
  const head = (await file.slice(0, 4000).text()).toUpperCase();
  return head.includes("NPS TRANSACTION STATEMENT") && head.includes("PRAN");
}
