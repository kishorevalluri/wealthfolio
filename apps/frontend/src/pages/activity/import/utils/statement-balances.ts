/**
 * Closing balances from a depository statement (CDSL CAS), checked against
 * what the account will hold once the import is done.
 */

import { shareKey } from "./share-key";
import type { DraftActivity } from "../context/import-context";
import type { AccountStatementBalances } from "@/lib/types";

/** Label the CDSL parser gives its holdings rows. */
export const HOLDING_BALANCE_LABEL = "HOLDING BALANCE";

export interface StatementBalance {
  /** The security's ISIN; empty for an NPS scheme, which has none. */
  isin: string;
  name: string;
  /** The statement's account for the row: a demat BO ID or a folio group. */
  account: string;
  quantity: number;
  /** YYYY-MM-DD */
  date: string;
}

export interface BalanceMismatch {
  isin: string;
  name: string;
  /** Quantity on the statement. */
  statement: number;
  /** Quantity the account will hold on the statement date after this import. */
  account: number;
}

/** Account-side inputs, kept to the fields the check reads. */
export interface HeldPosition {
  assetId?: string;
  isin?: string | null;
  /** Symbol and name, which identify an NPS scheme (it has no ISIN). */
  symbol?: string | null;
  name?: string | null;
  quantity: number;
}

/**
 * Key of an NPS scheme from its name, as the statement imports write it
 * ("ICICI PENSION FUND SCHEME E - TIER I"). NPS schemes have no ISIN.
 */
export function npsSchemeKey(text: string | null | undefined): string | undefined {
  const squashed = (text ?? "").trim().replace(/\s+/g, " ").toUpperCase();
  return squashed.includes("PENSION FUND SCHEME") ? `NPS:${squashed}` : undefined;
}

/** Key a statement balance is compared under: its ISIN, or its NPS scheme. */
function balanceKey(b: Pick<StatementBalance, "isin" | "name">): string {
  return b.isin || npsSchemeKey(b.name) || "";
}

export interface LaterActivity {
  assetId?: string;
  activityType: string;
  subtype?: string | null;
  quantity: string | number | null;
}

// MF units have 3 decimals.
const TOLERANCE = 0.0005;

function toNumber(value: string | number | null | undefined): number {
  if (typeof value === "number") return value;
  const n = parseFloat((value ?? "").replace(/,/g, ""));
  return Number.isFinite(n) ? n : 0;
}

/** Sign of a row's effect on quantity, or 0 when it has none. */
function quantitySign(activityType: string, subtype?: string | null): number {
  if (activityType === "ADJUSTMENT") {
    // The two rows of a conversion (a split or merger with an ISIN change).
    const kind = subtype?.trim().toUpperCase();
    return kind === "CONVERSION_IN" ? 1 : kind === "CONVERSION_OUT" ? -1 : 0;
  }
  switch (activityType) {
    case "BUY":
    case "TRANSFER_IN":
      return 1;
    case "SELL":
    case "TRANSFER_OUT":
      return -1;
    default:
      return 0;
  }
}

const MONTHS = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/**
 * Indian statements put the day first: 31-08-2026, 31/08/26 or 31-Aug-2026.
 * Read as a calendar date, so the time zone can't move it.
 */
export function parseStatementDate(text: string): string {
  const m = /^(\d{1,2})[-/ ]([A-Za-z]{3}|\d{1,2})[-/ ](\d{2}|\d{4})$/.exec(text.trim());
  if (!m) return "";
  const day = Number(m[1]);
  const month = /^\d+$/.test(m[2]) ? Number(m[2]) : MONTHS.indexOf(m[2].toLowerCase()) + 1;
  const year = m[3].length === 2 ? 2000 + Number(m[3]) : Number(m[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) return "";
  return `${year}-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}`;
}

/** Statement account of fund-house folios (not demat); joint ones add the holder. */
export const MF_FOLIOS_ACCOUNT = "MF FOLIOS";

function isMfFolioKey(key: string): boolean {
  return key === MF_FOLIOS_ACCOUNT || key.startsWith(`${MF_FOLIOS_ACCOUNT} (`);
}

/** Column of the statement account (BO ID) in the parser's rows. */
const ACCOUNT_COLUMN = 7;

/**
 * Reads the parser's HOLDING BALANCE rows: Date, label, security, ISIN,
 * quantity, ..., BO ID (the CDSL statement layout). A fund held in two
 * folios of one account is one balance.
 */
export function statementBalancesFromRows(rows: string[][]): StatementBalance[] {
  const byKey = new Map<string, StatementBalance>();
  for (const row of rows) {
    if (row[1] !== HOLDING_BALANCE_LABEL) continue;
    const isin = row[3]?.trim().toUpperCase() ?? "";
    // An NPS scheme has no ISIN: its name identifies it.
    const security = isin || npsSchemeKey(row[2]);
    if (!security) continue;
    const account = row[ACCOUNT_COLUMN]?.trim() ?? "";
    const key = `${account}|${security}`;
    const existing = byKey.get(key);
    if (existing) {
      existing.quantity = Number((existing.quantity + toNumber(row[4])).toFixed(10));
      continue;
    }
    byKey.set(key, {
      isin,
      name: row[2]?.trim() ?? "",
      account,
      quantity: toNumber(row[4]),
      date: parseStatementDate(row[0] ?? ""),
    });
  }
  return [...byKey.values()];
}

/**
 * Groups statement balances by the Wealthfolio account they will be checked
 * against: the account the import's own rows from that statement account
 * go to (as resolved for each row, including changes made in review).
 * Without an account column, every balance goes to the selected account.
 * A statement account with no rows in this import is checked against the
 * account it is mapped to in the import mapping, if any (a demat account
 * with no trades that month still holds shares the app can compare);
 * otherwise it is not checked.
 */
export function balancesByAccount({
  balances,
  drafts,
  accountColumn,
  defaultAccountId,
  accountMappings,
}: {
  balances: StatementBalance[];
  drafts: Pick<DraftActivity, "rawRow" | "accountId">[];
  /** Index of the account column in the raw rows, or -1 without one. */
  accountColumn: number;
  defaultAccountId: string;
  /** Saved statement account -> account mappings (the import mapping). */
  accountMappings?: Record<string, string>;
}): Map<string, StatementBalance[]> {
  // Statement account -> the account most of its rows go to.
  const counts = new Map<string, Map<string, number>>();
  if (accountColumn >= 0) {
    for (const d of drafts) {
      if (!d.accountId) continue;
      const key = d.rawRow?.[accountColumn]?.trim() ?? "";
      const byAccount = counts.get(key) ?? new Map<string, number>();
      byAccount.set(d.accountId, (byAccount.get(d.accountId) ?? 0) + 1);
      counts.set(key, byAccount);
    }
  }
  const mostRowsGoTo = (key: string): string | undefined => {
    const byAccount = counts.get(key);
    if (!byAccount) return undefined;
    return [...byAccount.entries()].sort((a, b) => b[1] - a[1])[0]?.[0];
  };
  // Folios held with the fund houses, one key per investor section (sole,
  // joint). A section with no rows this month is still held in the same
  // fund account as the others: leaving it out would make the account look
  // bigger than the statement for every fund held in both sections.
  const mfAccount = [...counts.keys()]
    .filter(isMfFolioKey)
    .sort()
    .map(mostRowsGoTo)
    .find((id) => id !== undefined);
  const accountFor = (key: string): string | undefined => {
    if (accountColumn < 0) return defaultAccountId || undefined;
    const withRows = mostRowsGoTo(key);
    if (withRows) return withRows;
    // Mapped in the import mapping: checked there, even with no rows.
    const mapped = accountMappings?.[key];
    if (mapped) return mapped;
    return isMfFolioKey(key) ? mfAccount : undefined;
  };

  const groups = new Map<string, StatementBalance[]>();
  for (const b of balances) {
    const accountId = accountFor(b.account);
    if (!accountId) continue;
    const list = groups.get(accountId) ?? [];
    // Two statement accounts going to one account: add up their balances.
    const same = list.find((x) => balanceKey(x) === balanceKey(b));
    if (same) {
      same.quantity = Number((same.quantity + b.quantity).toFixed(10));
    } else {
      list.push({ ...b });
    }
    groups.set(accountId, list);
  }
  return groups;
}

/**
 * The statement's balances to keep after the import, one entry per account
 * (grouped as {@link balancesByAccount} groups them), so the Health Center can
 * keep comparing them with the account. Balances without a readable date are
 * left out.
 */
export function statementsToSave(args: {
  balances: StatementBalance[];
  drafts: Pick<DraftActivity, "rawRow" | "accountId">[];
  accountColumn: number;
  defaultAccountId: string;
  accountMappings?: Record<string, string>;
}): AccountStatementBalances[] {
  return [...balancesByAccount(args).entries()]
    .map(([accountId, list]) => ({
      accountId,
      statementDate: list[0]?.date ?? "",
      // Only balances with an ISIN: the Health Center matches by ISIN.
      balances: list
        .filter((b) => b.isin)
        .map((b) => ({
          isin: b.isin,
          name: b.name,
          quantity: String(b.quantity),
        })),
    }))
    .filter((s) => /^\d{4}-\d{2}-\d{2}$/.test(s.statementDate) && s.balances.length > 0);
}

function willImport(draft: DraftActivity): boolean {
  if (draft.status === "duplicate") return !!draft.forceImport;
  return draft.status === "valid" || draft.status === "warning";
}

const shareOf = (isin: string) => shareKey(isin) ?? isin;

/**
 * Whether a security is held in whole units: an Indian share (INE), or an ETF
 * by any of its names (an ETF fund of funds is an ordinary fund). Fractions of
 * these are settled in cash, so a gap under one unit is not a mismatch. Fund
 * and NPS units are compared to the third decimal.
 */
function tradesInWholeUnits(isin: string, names: (string | null | undefined)[]): boolean {
  const code = isin.toUpperCase();
  if (code.startsWith("INE")) return true;
  if (!code.startsWith("INF")) return false;
  return names.some((name) => {
    const upper = (name ?? "").toUpperCase();
    if (upper.includes("FOF") || upper.includes("FUND OF FUND")) return false;
    return upper.split(/[^A-Z0-9]+/).some((word) => word === "ETF" || word.endsWith("BEES"));
  });
}

/**
 * Compares each statement balance with the account: today's holdings, less
 * activity after the statement date, plus the rows this import adds.
 */
export function findBalanceMismatches({
  balances,
  holdings,
  laterActivities,
  drafts,
}: {
  balances: StatementBalance[];
  holdings: HeldPosition[];
  laterActivities: LaterActivity[];
  drafts: DraftActivity[];
}): BalanceMismatch[] {
  // Securities are keyed by ISIN, or by NPS scheme name for NPS.
  const isinByAsset = new Map<string, string>();
  const held = new Map<string, number>();
  const heldNames = new Map<string, string>();
  const draftKey = (d: DraftActivity) =>
    d.isin?.trim().toUpperCase() || npsSchemeKey(d.symbol) || npsSchemeKey(d.symbolName);
  for (const h of holdings) {
    const isin = h.isin?.trim().toUpperCase() || npsSchemeKey(h.name) || npsSchemeKey(h.symbol);
    if (!isin) continue;
    if (h.assetId) isinByAsset.set(h.assetId, isin);
    if (h.name) heldNames.set(shareOf(isin), h.name);
    held.set(shareOf(isin), (held.get(shareOf(isin)) ?? 0) + h.quantity);
  }
  for (const d of drafts) {
    const key = draftKey(d);
    if (d.assetId && key) isinByAsset.set(d.assetId, key);
  }
  const add = (isin: string | undefined, delta: number) => {
    if (!isin || delta === 0) return;
    held.set(shareOf(isin), (held.get(shareOf(isin)) ?? 0) + delta);
  };

  for (const a of laterActivities) {
    const isin = a.assetId ? isinByAsset.get(a.assetId) : undefined;
    add(isin, -quantitySign(a.activityType, a.subtype) * Math.abs(toNumber(a.quantity)));
  }
  for (const d of drafts) {
    if (!willImport(d)) continue;
    const isin = draftKey(d) || (d.assetId ? isinByAsset.get(d.assetId) : undefined);
    add(isin, quantitySign(d.activityType, d.subtype) * Math.abs(toNumber(d.quantity)));
  }

  // A split renumbers the ISIN, so one share's ISINs are counted together.
  const stated = new Map<string, StatementBalance>();
  for (const b of balances) {
    const key = shareOf(balanceKey(b));
    const seen = stated.get(key);
    stated.set(key, seen ? { ...b, quantity: seen.quantity + b.quantity } : { ...b });
  }

  return [...stated.values()]
    .map((b) => ({
      isin: b.isin,
      name: b.name,
      statement: b.quantity,
      account: held.get(shareOf(balanceKey(b))) ?? 0,
    }))
    .filter((m) => {
      const names = [m.name, heldNames.get(shareOf(m.isin))];
      const least = tradesInWholeUnits(m.isin, names) ? 1 - TOLERANCE : TOLERANCE;
      return Math.abs(m.statement - m.account) > least;
    });
}

/**
 * Holdings rows for a holdings-mode import: positions held on the statement
 * date. A security sold out during the month is listed with zero quantity;
 * leaving it out of the snapshot is what closes it.
 */
export function statementHoldingRows(rows: string[][]): string[][] {
  return rows.filter((row) => row[1] === HOLDING_BALANCE_LABEL && toNumber(row[4]) !== 0);
}

/**
 * Statement accounts that hold securities but have no rows to import (no
 * trades that month), in the order they appear. A folio group is left out:
 * it is checked against the mutual fund account without a link.
 */
export function idleStatementAccounts(
  balances: StatementBalance[],
  accountsWithRows: readonly string[],
): string[] {
  const withRows = new Set(accountsWithRows.map((a) => a.trim()));
  const idle = new Set<string>();
  for (const b of balances) {
    const key = b.account.trim();
    if (key && !withRows.has(key) && !isMfFolioKey(key)) idle.add(key);
  }
  return [...idle];
}

/**
 * The account values of a file's rows plus its statement accounts with no
 * rows, so those are matched to app accounts (by number or name) too.
 */
export function withIdleStatementAccounts(
  rowAccounts: string[],
  balances: StatementBalance[],
): string[] {
  return [...rowAccounts, ...idleStatementAccounts(balances, rowAccounts)];
}

/** Statement accounts (BO IDs and folio groups) in the order they appear. */
export function statementAccounts(rows: string[][]): string[] {
  const seen = new Set<string>();
  for (const row of rows) {
    const account = row[ACCOUNT_COLUMN]?.trim();
    if (account) seen.add(account);
  }
  return [...seen];
}

/** Rows of one statement account, or every row for an empty selection. */
export function rowsForStatementAccount(rows: string[][], account: string): string[][] {
  if (!account) return rows;
  return rows.filter((row) => row[ACCOUNT_COLUMN]?.trim() === account);
}
