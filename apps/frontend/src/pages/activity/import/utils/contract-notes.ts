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
 * NPS statements of several months or years, read as one:
 *
 * - transactions once each, though statements overlap (the same statement
 *   fetched twice, or a yearly CSV and the monthly PDFs of that year, which
 *   word rows differently): a row matching one of another file by date,
 *   type, scheme, units and amount is that row again;
 * - the closing balances of the newest statement only, one per scheme, so
 *   the balance check compares the account with one day's balances (a
 *   scheme switched out earlier is left out of later statements).
 */
function combineNpsRows(results: { result: ParsedPdfResult }[]): string[][] {
  const dated = (row: string[]) => parseStatementDate(row[0] ?? "");
  const isHolding = (row: string[]) => row[1] === HOLDING_BALANCE_LABEL;
  const key = (row: string[]) =>
    [dated(row), row[1], row[SECURITY_COLUMN], Number(row[4]), Number(row[6])].join("|");

  // How many times each transaction appears in the file that has it most.
  const wanted = new Map<string, number>();
  for (const { result } of results) {
    const counts = new Map<string, number>();
    for (const row of result.parsed.rows) {
      if (isHolding(row)) continue;
      counts.set(key(row), (counts.get(key(row)) ?? 0) + 1);
    }
    for (const [k, n] of counts) wanted.set(k, Math.max(wanted.get(k) ?? 0, n));
  }

  const all = results.flatMap(({ result }) => result.parsed.rows);
  const newest = all
    .filter(isHolding)
    .reduce((max, row) => (dated(row) > max ? dated(row) : max), "");
  const kept = new Map<string, number>();
  const holdingsSeen = new Set<string>();
  return all
    .filter((row) => {
      if (isHolding(row)) {
        const scheme = row[SECURITY_COLUMN] ?? "";
        if (dated(row) !== newest || holdingsSeen.has(scheme)) return false;
        holdingsSeen.add(scheme);
        return true;
      }
      const k = key(row);
      const n = kept.get(k) ?? 0;
      if (n >= (wanted.get(k) ?? 0)) return false;
      kept.set(k, n + 1);
      return true;
    })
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
