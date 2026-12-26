import { format } from "date-fns";

import type { DraftActivity } from "../context/import-context";
import { isNpsOpeningDraft, NPS_OPENING_SKIP_REASON } from "./draft-utils";
import { npsSchemeKey, parseStatementDate } from "./statement-balances";

/** An NPS scheme's opening units the account lacks on the statement's first day. */
export interface NpsOpeningShortfall {
  /** Row of the opening draft. */
  rowIndex: number;
  scheme: string;
  /** yyyy-mm-dd */
  date: string;
  /** Opening units on the statement. */
  statement: number;
  /** Units the account holds at the start of that day, with this import. */
  account: number;
}

export interface NpsHolding {
  assetId?: string;
  symbol?: string | null;
  name?: string | null;
  quantity: number;
}

export interface NpsStoredActivity {
  assetId?: string;
  activityType: string;
  date: Date | string;
  quantity: string | number | null;
}

// NPS units have 4 decimals.
const TOLERANCE = 0.00005;

function toNumber(value: string | number | null | undefined): number {
  if (typeof value === "number") return value;
  const n = parseFloat((value ?? "").replace(/,/g, ""));
  return Number.isFinite(n) ? n : 0;
}

function sign(activityType: string): number {
  if (activityType === "BUY" || activityType === "TRANSFER_IN") return 1;
  if (activityType === "SELL" || activityType === "TRANSFER_OUT") return -1;
  return 0;
}

/** A draft's day as the statement gives it, so time zones can't move it. */
function draftDay(draft: Pick<DraftActivity, "rawRow" | "activityDate">): string {
  const fromStatement = parseStatementDate(draft.rawRow?.[0] ?? "");
  if (fromStatement) return fromStatement;
  const parsed = new Date(draft.activityDate);
  return Number.isNaN(parsed.getTime()) ? "" : format(parsed, "yyyy-MM-dd");
}

function storedDay(date: Date | string): string {
  const parsed = typeof date === "string" ? new Date(date) : date;
  return Number.isNaN(parsed.getTime()) ? "" : format(parsed, "yyyy-MM-dd");
}

function willImport(draft: DraftActivity): boolean {
  if (draft.status === "duplicate") return !!draft.forceImport;
  return draft.status === "valid" || draft.status === "warning";
}

/**
 * The opening balances (the earliest left-out opening row of each scheme)
 * that the account doesn't hold on the statement's first day: what it holds
 * today, less stored activity from that day on, plus this import's rows
 * before it.
 */
export function npsOpeningShortfalls({
  drafts,
  holdings,
  activities,
}: {
  drafts: DraftActivity[];
  holdings: NpsHolding[];
  activities: NpsStoredActivity[];
}): NpsOpeningShortfall[] {
  const keyOfDraft = (d: DraftActivity) => npsSchemeKey(d.symbol) ?? npsSchemeKey(d.symbolName);

  const earliest = new Map<string, DraftActivity>();
  for (const d of drafts) {
    if (!isNpsOpeningDraft(d) || d.status !== "skipped" || d.skipReason !== NPS_OPENING_SKIP_REASON)
      continue;
    const key = keyOfDraft(d);
    if (!key) continue;
    const seen = earliest.get(key);
    if (!seen || draftDay(d) < draftDay(seen)) earliest.set(key, d);
  }

  const keyByAsset = new Map<string, string>();
  const heldNow = new Map<string, number>();
  for (const h of holdings) {
    const key = npsSchemeKey(h.name) ?? npsSchemeKey(h.symbol);
    if (!key) continue;
    if (h.assetId) keyByAsset.set(h.assetId, key);
    heldNow.set(key, (heldNow.get(key) ?? 0) + h.quantity);
  }
  for (const d of drafts) {
    const key = keyOfDraft(d);
    if (d.assetId && key) keyByAsset.set(d.assetId, key);
  }

  const out: NpsOpeningShortfall[] = [];
  for (const [key, opening] of earliest) {
    const day = draftDay(opening);
    let units = heldNow.get(key) ?? 0;
    for (const a of activities) {
      if (!a.assetId || keyByAsset.get(a.assetId) !== key) continue;
      if (storedDay(a.date) >= day) units -= sign(a.activityType) * Math.abs(toNumber(a.quantity));
    }
    for (const d of drafts) {
      if (!willImport(d) || keyOfDraft(d) !== key) continue;
      if (draftDay(d) < day) units += sign(d.activityType) * Math.abs(toNumber(d.quantity));
    }
    const statement = Math.abs(toNumber(opening.quantity));
    if (Math.abs(units - statement) > TOLERANCE) {
      out.push({
        rowIndex: opening.rowIndex,
        scheme: opening.symbol ?? "",
        date: day,
        statement,
        account: Number(units.toFixed(6)),
      });
    }
  }
  return out.sort((a, b) => a.date.localeCompare(b.date) || a.scheme.localeCompare(b.scheme));
}
