import type { ParsedPdfResult } from "@/lib/types";

import { HOLDING_BALANCE_LABEL, parseStatementDate } from "./statement-balances";

/** Thrown when several files are picked and one of them is not a contract note. */
export class NotAllContractNotesError extends Error {
  constructor(public readonly fileName: string) {
    super(`${fileName} is not a broker contract note`);
    this.name = "NotAllContractNotesError";
  }
}

/** Statement types that can be read together into one import. */
const COMBINABLE = new Set(["CONTRACT_NOTE", "NPS_STATEMENT"]);

/** Column of the security in the NPS (CDSL layout) rows. */
const SECURITY_COLUMN = 2;

/**
 * NPS statements of several months or years: every transaction row, and
 * only the latest closing balance of each scheme, so the balance check
 * compares the account with the newest statement.
 */
function combineNpsRows(results: { result: ParsedPdfResult }[]): string[][] {
  const dated = (row: string[]) => parseStatementDate(row[0] ?? "");
  const latest = new Map<string, string>();
  const all = results.flatMap(({ result }) => result.parsed.rows);
  for (const row of all) {
    if (row[1] !== HOLDING_BALANCE_LABEL) continue;
    const key = row[SECURITY_COLUMN] ?? "";
    if ((latest.get(key) ?? "") < dated(row)) latest.set(key, dated(row));
  }
  return all
    .filter(
      (row) =>
        row[1] !== HOLDING_BALANCE_LABEL || latest.get(row[SECURITY_COLUMN] ?? "") === dated(row),
    )
    .map((row, index) => ({ row, index }))
    .sort((a, b) => dated(a.row).localeCompare(dated(b.row)) || a.index - b.index)
    .map(({ row }) => row);
}

/**
 * Several contract notes, or several NPS statements, read as one import:
 * their rows together, in date order (a contract note's parser writes the
 * date and time first), under the first file's headers and template. Each
 * note's charges stay on its own rows.
 */
export function combineContractNotes(
  results: { fileName: string; result: ParsedPdfResult }[],
): ParsedPdfResult {
  if (results.length === 0) {
    throw new Error("No files to combine");
  }
  if (results.length === 1) {
    return results[0].result;
  }
  const kind = results[0].result.statementType;
  const other = results.find(
    ({ result }) => !COMBINABLE.has(result.statementType) || result.statementType !== kind,
  );
  if (other) {
    throw new NotAllContractNotesError(other.fileName);
  }
  const first = results[0].result;
  const rows =
    kind === "NPS_STATEMENT"
      ? combineNpsRows(results)
      : results
          .flatMap(({ result }) => result.parsed.rows)
          .map((row, index) => ({ row, index }))
          .sort((a, b) => (a.row[0] ?? "").localeCompare(b.row[0] ?? "") || a.index - b.index)
          .map(({ row }) => row);
  return {
    ...first,
    parsed: {
      ...first.parsed,
      rows,
      rowCount: rows.length,
      errors: results.flatMap(({ result }) => result.parsed.errors ?? []),
    },
  };
}
