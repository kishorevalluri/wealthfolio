import englishActivity from "@/i18n/locales/en/activity.json";
import type { LocalDraftErrorMessages } from "./draft-validation-messages";
import {
  ACTIVITY_SUBTYPES,
  AccountType,
  ActivityType,
  ImportFormat,
  POSITION_INTENT_ALIASES,
} from "@/lib/constants";
import { canonicalizeActivitySubtype } from "@/lib/activity-utils";
import type { ActivityImport } from "@/lib/types";
import { type DateOrder, detectDateOrder, tryParseDate } from "@/lib/utils";
import { isValid, parse, parseISO } from "date-fns";
import { findMappedActivityType } from "./activity-type-mapping";
import { getDateFnsPattern } from "./date-format-options";
import { normalizeInstrumentType, splitInstrumentPrefixedSymbol } from "./instrument-type";
import { isNpsAccount } from "./validation-utils";
import { buildImportAssetCandidateKey } from "./asset-review-utils";
import {
  parseNumericValue,
  parseSignedNumericValue,
  hasPositiveValue,
  hasNonZeroValue,
  resolveCashActivityFields,
} from "./review-draft-utils";
import type { DraftActivity, DraftActivityStatus } from "../context";
import {
  getAllowedActivityTypesForAccountType,
  isTransactionImportProfile,
  type ActivityImportProfile,
} from "./activity-import-profile";

// ---------------------------------------------------------------------------
// Skip sentinel — used in activity mappings to exclude rows from import
// ---------------------------------------------------------------------------

/** Sentinel value for activity types the user chooses to skip during import. */
export const ACTIVITY_SKIP = "_SKIP_";
const IMPORTABLE_ACTIVITY_TYPES = new Set<string>(
  Object.values(ActivityType).filter((type) => type !== ActivityType.UNKNOWN),
);

// ---------------------------------------------------------------------------
// Fallback-column helpers — support `string | string[]` in fieldMappings
// ---------------------------------------------------------------------------

/** Return the first (primary) header name, or undefined. */
export function primaryHeader(value: string | string[] | undefined): string | undefined {
  if (!value) return undefined;
  return Array.isArray(value) ? value[0] : value;
}

/** True when at least one listed header exists in `headers`. */
export function isFieldMapped(value: string | string[] | undefined, headers: string[]): boolean {
  if (!value) return false;
  if (Array.isArray(value)) return value.some((h) => headers.includes(h));
  return headers.includes(value);
}

export function mergeIssueMaps(
  current: Record<string, string[]>,
  incoming: Record<string, string[]>,
): Record<string, string[]> {
  const merged: Record<string, string[]> = { ...current };
  for (const [key, messages] of Object.entries(incoming)) {
    const existing = merged[key] ?? [];
    const next = [...existing];
    for (const message of messages) {
      if (!next.includes(message)) {
        next.push(message);
      }
    }
    merged[key] = next;
  }
  return merged;
}

export function hasDuplicateWarning(draft: DraftActivity): boolean {
  const hasDuplicateLineNumber = typeof draft.duplicateOfLineNumber === "number";
  return Boolean(
    draft.duplicateOfId || hasDuplicateLineNumber || draft.warnings?._duplicate?.length,
  );
}

function defaultCreditBoundary(
  activityType: string | undefined,
  subtype: string | undefined,
): boolean | undefined {
  if (activityType?.trim().toUpperCase() !== ActivityType.CREDIT) {
    return undefined;
  }

  const canonicalSubtype = canonicalizeActivitySubtype(activityType, subtype?.trim());
  return canonicalSubtype === ACTIVITY_SUBTYPES.BONUS ? true : undefined;
}

function hasExpenseReversalInference(
  activityType: string | undefined,
  subtype: string | undefined,
  rawType?: string,
  rawSubtype?: string,
): boolean {
  if (activityType?.trim().toUpperCase() !== ActivityType.CREDIT) return false;

  const canonicalSubtype = canonicalizeActivitySubtype(activityType, subtype?.trim());
  return (
    canonicalSubtype === ACTIVITY_SUBTYPES.REIMBURSEMENT ||
    [rawType, rawSubtype].some((label) =>
      EXTERNAL_EXPENSE_REVERSAL_LABELS.has(normalizeSignAwareActivityLabel(label)),
    )
  );
}

export function inferExpenseReversalBoundary(
  activityType: string | undefined,
  subtype: string | undefined,
  accountType: string | undefined,
  rawType?: string,
  rawSubtype?: string,
): boolean | undefined {
  if (activityType?.trim().toUpperCase() !== ActivityType.CREDIT) {
    return undefined;
  }

  const defaultBoundary = defaultCreditBoundary(activityType, subtype);
  if (defaultBoundary !== undefined) return defaultBoundary;
  if (accountType !== AccountType.CASH) {
    return undefined;
  }

  return hasExpenseReversalInference(activityType, subtype, rawType, rawSubtype) ? true : undefined;
}

export function reconcileExpenseReversalBoundary(
  currentDraft: DraftActivity,
  updates: Partial<DraftActivity>,
  accountTypeById: ReadonlyMap<string, AccountType>,
): Partial<DraftActivity> {
  const changesBoundaryInputs = ["accountId", "activityType", "subtype"].some(
    (field) => field in updates,
  );
  if (!changesBoundaryInputs || "isExternal" in updates) {
    return updates;
  }
  if (currentDraft.isExternal === false) {
    return updates;
  }

  const mergedDraft = { ...currentDraft, ...updates };
  const currentIsCredit = currentDraft.activityType?.trim().toUpperCase() === ActivityType.CREDIT;
  const mergedIsCredit = mergedDraft.activityType?.trim().toUpperCase() === ActivityType.CREDIT;
  if (!currentIsCredit && !mergedIsCredit) {
    return updates;
  }

  let boundaryInference = currentDraft.boundaryInference;
  if (
    boundaryInference === undefined &&
    currentIsCredit &&
    canonicalizeActivitySubtype(currentDraft.activityType, currentDraft.subtype?.trim()) ===
      ACTIVITY_SUBTYPES.REIMBURSEMENT
  ) {
    boundaryInference = "expense-reversal";
  }

  if ("activityType" in updates && !mergedIsCredit) {
    boundaryInference = undefined;
  }
  if ("subtype" in updates) {
    boundaryInference =
      mergedIsCredit &&
      canonicalizeActivitySubtype(mergedDraft.activityType, mergedDraft.subtype?.trim()) ===
        ACTIVITY_SUBTYPES.REIMBURSEMENT
        ? "expense-reversal"
        : undefined;
  }

  const isExternal =
    defaultCreditBoundary(mergedDraft.activityType, mergedDraft.subtype) ??
    (mergedIsCredit &&
    boundaryInference === "expense-reversal" &&
    accountTypeById.get(mergedDraft.accountId) === AccountType.CASH
      ? true
      : undefined);
  const reconciled: Partial<DraftActivity> = {
    ...updates,
    isExternal,
  };
  if (boundaryInference !== currentDraft.boundaryInference) {
    reconciled.boundaryInference = boundaryInference;
  }
  return reconciled;
}

/**
 * Schwab dates some rows "09/16/2026 as of 09/15/2026": the date the row
 * posted, then the date it took effect. The posting date is the one read.
 */
const AS_OF_SUFFIX_RE = /\s+as\s+of\b.*$/i;

/**
 * Parse a date value using the configured format (priority) then auto-detection fallback.
 * Returns a full ISO datetime string preserving any time component from the source.
 */
export function parseDateValue(
  value: string | undefined,
  dateFormat: string,
  order?: DateOrder,
): string {
  if (!value || value.trim() === "") return "";

  const trimmed = value.trim();
  const dateText = trimmed.replace(AS_OF_SUFFIX_RE, "");

  // 1. If user specified a format, try it first
  const pattern = getDateFnsPattern(dateFormat);
  if (pattern) {
    try {
      const parsed = parse(dateText, pattern, new Date());
      if (isValid(parsed)) return parsed.toISOString();
    } catch {
      // fall through to auto-detection
    }
  }

  // 2. For ISO8601 preset, try parseISO directly
  if (dateFormat === "ISO8601") {
    try {
      const parsed = parseISO(dateText);
      if (isValid(parsed)) return parsed.toISOString();
    } catch {
      // fall through
    }
  }

  // 3. Auto-detection fallback (handles 80+ formats)
  const autoDetected = tryParseDate(dateText, order);
  if (autoDetected) return autoDetected.toISOString();

  // 4. Return as-is if nothing works (will surface as validation error)
  return trimmed;
}

/**
 * Map a CSV activity type value to a Wealthfolio activity type.
 * Returns only explicit user/template mappings.
 */
export function mapActivityType(
  csvValue: string | undefined,
  activityMappings: Record<string, string[]>,
): string | undefined {
  if (!csvValue) return undefined;
  return findMappedActivityType(csvValue, activityMappings) ?? undefined;
}

const SIGNED_FX_TRANSFER_LABELS = new Set([
  "FXEXCHANGE",
  "FXCONVERSION",
  "CURRENCYEXCHANGE",
  "CURRENCYCONVERSION",
  "FOREIGNEXCHANGE",
  "FOREIGNEXCHANGECONVERSION",
]);

const SIGNED_CASH_MOVEMENT_LABELS = new Set(["TRANSFER", "TRANSFERTF", "MONEYMOVEMENT"]);

const SIGNED_SECURITY_TRANSFER_LABELS = new Set(["INTERNALSECURITYTRANSFER"]);

const REIMBURSEMENT_LABELS = new Set([
  "REIMBURSEMENT",
  "REIMBURSED",
  "REIMBURSE",
  "EXPENSEREIMBURSEMENT",
]);

const REFUND_LABELS = new Set([
  "REFUND",
  "RETURN",
  "REVERSAL",
  "STATEMENTCREDIT",
  "CREDITADJUSTMENT",
  "MERCHANTREFUND",
  "PURCHASEREFUND",
  "PURCHASERETURN",
]);

const REBATE_LABELS = new Set(["REBATE", "CASHBACK", "REWARDS"]);
const EXTERNAL_EXPENSE_REVERSAL_LABELS = new Set([
  ...REIMBURSEMENT_LABELS,
  "MERCHANTREFUND",
  "PURCHASEREFUND",
  "PURCHASERETURN",
  "CASHBACK",
]);

function normalizeSignAwareActivityLabel(value: string | undefined): string {
  return (
    value
      ?.trim()
      .toUpperCase()
      .replace(/[\s_-]+/g, "") ?? ""
  );
}

function inferSignedFxTransferType(
  csvValue: string | undefined,
  signedAmount: string | undefined,
): typeof ActivityType.TRANSFER_IN | typeof ActivityType.TRANSFER_OUT | undefined {
  if (!SIGNED_FX_TRANSFER_LABELS.has(normalizeSignAwareActivityLabel(csvValue))) {
    return undefined;
  }

  if (signedAmount == null) return undefined;
  const amount = Number(signedAmount);
  if (!Number.isFinite(amount) || amount === 0) return undefined;

  return amount < 0 ? ActivityType.TRANSFER_OUT : ActivityType.TRANSFER_IN;
}

function signedDirection(value: string | undefined): "positive" | "negative" | undefined {
  if (value == null) return undefined;
  const amount = Number(value);
  if (!Number.isFinite(amount) || amount === 0) return undefined;
  return amount < 0 ? "negative" : "positive";
}

const BUY_POSITION_INTENT_ALIASES = [
  ...POSITION_INTENT_ALIASES[ActivityType.BUY][ACTIVITY_SUBTYPES.POSITION_OPEN],
  ...POSITION_INTENT_ALIASES[ActivityType.BUY][ACTIVITY_SUBTYPES.POSITION_CLOSE],
] as readonly string[];
const SELL_POSITION_INTENT_ALIASES = [
  ...POSITION_INTENT_ALIASES[ActivityType.SELL][ACTIVITY_SUBTYPES.POSITION_OPEN],
  ...POSITION_INTENT_ALIASES[ActivityType.SELL][ACTIVITY_SUBTYPES.POSITION_CLOSE],
] as readonly string[];

function inferTradeTypeFromPositionIntentSubtype(
  subtypeValue: string | undefined,
): typeof ActivityType.BUY | typeof ActivityType.SELL | undefined {
  const subtype = normalizeSignAwareActivityLabel(subtypeValue);
  if (BUY_POSITION_INTENT_ALIASES.includes(subtype)) {
    return ActivityType.BUY;
  }
  if (SELL_POSITION_INTENT_ALIASES.includes(subtype)) {
    return ActivityType.SELL;
  }
  return undefined;
}

function inferSignedTradeType(
  csvValue: string | undefined,
  subtypeValue: string | undefined,
  signedQuantity: string | undefined,
  signedAmount: string | undefined,
): typeof ActivityType.BUY | typeof ActivityType.SELL | undefined {
  if (normalizeSignAwareActivityLabel(csvValue) !== "TRADE") {
    return undefined;
  }

  const subtype = normalizeSignAwareActivityLabel(subtypeValue);
  if (subtype === "BUY" || subtype === "DRIP") return ActivityType.BUY;
  if (subtype === "SELL") return ActivityType.SELL;
  const positionIntentType = inferTradeTypeFromPositionIntentSubtype(subtypeValue);
  if (positionIntentType) return positionIntentType;

  const quantityDirection = signedDirection(signedQuantity);
  if (quantityDirection) {
    return quantityDirection === "negative" ? ActivityType.SELL : ActivityType.BUY;
  }

  const amountDirection = signedDirection(signedAmount);
  if (!amountDirection) return undefined;
  return amountDirection === "positive" ? ActivityType.SELL : ActivityType.BUY;
}

function inferSignedCashMovementType(
  csvValue: string | undefined,
  signedAmount: string | undefined,
  mappedActivityType: string | undefined,
): typeof ActivityType.DEPOSIT | typeof ActivityType.WITHDRAWAL | undefined {
  if (!SIGNED_CASH_MOVEMENT_LABELS.has(normalizeSignAwareActivityLabel(csvValue))) {
    return undefined;
  }
  if (
    mappedActivityType !== ActivityType.DEPOSIT &&
    mappedActivityType !== ActivityType.WITHDRAWAL
  ) {
    return undefined;
  }

  const direction = signedDirection(signedAmount);
  if (!direction) return undefined;
  return direction === "negative" ? ActivityType.WITHDRAWAL : ActivityType.DEPOSIT;
}

function inferSignedSecurityTransferType(
  csvValue: string | undefined,
  signedQuantity: string | undefined,
  signedAmount: string | undefined,
): typeof ActivityType.TRANSFER_IN | typeof ActivityType.TRANSFER_OUT | undefined {
  if (!SIGNED_SECURITY_TRANSFER_LABELS.has(normalizeSignAwareActivityLabel(csvValue))) {
    return undefined;
  }

  const direction = signedDirection(signedQuantity) ?? signedDirection(signedAmount);
  if (!direction) return undefined;
  return direction === "negative" ? ActivityType.TRANSFER_OUT : ActivityType.TRANSFER_IN;
}

/**
 * Map a CSV symbol to a resolved symbol, optionally with exchange MIC and name metadata
 */
export function mapSymbol(
  csvSymbol: string | undefined,
  symbolMappings: Record<string, string>,
  symbolMappingMeta?: Record<
    string,
    {
      exchangeMic?: string;
      symbolName?: string;
      quoteCcy?: string;
      instrumentType?: string;
      quoteMode?: string;
      providerId?: string;
      providerSymbol?: string;
    }
  >,
): {
  symbol: string | undefined;
  exchangeMic?: string;
  symbolName?: string;
  quoteCcy?: string;
  instrumentType?: string;
  quoteMode?: string;
  providerId?: string;
  providerSymbol?: string;
} {
  if (!csvSymbol) return { symbol: undefined };

  const trimmed = csvSymbol.trim();
  const symbol = symbolMappings[trimmed] || trimmed;
  const meta = symbolMappingMeta?.[trimmed];
  return {
    symbol,
    exchangeMic: meta?.exchangeMic,
    symbolName: meta?.symbolName,
    quoteCcy: meta?.quoteCcy,
    instrumentType: meta?.instrumentType,
    quoteMode: meta?.quoteMode,
    providerId: meta?.providerId,
    providerSymbol: meta?.providerSymbol,
  };
}

/**
 * NPS rows (account "NPS PRAN", from a CDSL e-CAS or an NPS statement) become
 * rupee assets named after the scheme, priced from NPS Trust's daily NAVs,
 * unless the person mapped the scheme themselves.
 */
export function withNpsDefaults<T extends ReturnType<typeof mapSymbol>>(
  mapped: T,
  csvSymbol: string | undefined,
  account: string | undefined,
  symbolMappingMeta?: Record<string, unknown>,
): T {
  const trimmed = csvSymbol?.trim();
  if (!trimmed || !isNpsAccount(account) || symbolMappingMeta?.[trimmed]) return mapped;
  return {
    ...mapped,
    symbolName: mapped.symbolName ?? trimmed,
    quoteCcy: mapped.quoteCcy ?? "INR",
    quoteMode: mapped.quoteMode ?? "MARKET",
  };
}

/**
 * Validate a draft activity and return errors/warnings
 */
/** A price written as zero, as opposed to a missing one. */
function isExplicitZero(value: string | null | undefined): boolean {
  if (value == null || String(value).trim() === "") return false;
  const n = Number(value);
  return Number.isFinite(n) && n === 0;
}

export function validateDraft(
  draft: Partial<DraftActivity>,
  accountTypeById?: Map<string, string>,
): {
  status: DraftActivityStatus;
  errors: Record<string, string[]>;
  localErrorMessages: LocalDraftErrorMessages;
  warnings: Record<string, string[]>;
} {
  const errors: Record<string, string[]> = {};
  const warnings: Record<string, string[]> = {};
  const localKeys = new Map<string, string>();
  const localMessage = (
    key: `activity:validation.${keyof typeof englishActivity.validation}`,
  ): string => {
    const name = key.slice(
      "activity:validation.".length,
    ) as keyof typeof englishActivity.validation;
    const message = englishActivity.validation[name];
    localKeys.set(message, key);
    return message;
  };

  const activityType = draft.activityType?.toUpperCase();
  const subtype = draft.subtype?.trim().toUpperCase();

  // Required field validation
  if (!draft.activityDate) {
    errors.activityDate = [localMessage("activity:validation.date_is_required")];
  } else {
    // A cell no format could read stays raw text; a grid edit stores a Date.
    const date = draft.activityDate as string | Date;
    if (!isValid(typeof date === "string" ? parseISO(date) : date)) {
      errors.activityDate = [localMessage("activity:validation.date_not_recognized")];
    }
  }

  if (!draft.activityType) {
    errors.activityType = [localMessage("activity:validation.activity_type_is_required")];
  } else if (!IMPORTABLE_ACTIVITY_TYPES.has(draft.activityType.toUpperCase() as ActivityType)) {
    errors.activityType = [localMessage("activity:validation.map_type")];
  }

  // SPLIT is a ratio event — currency is not meaningful
  if (!draft.currency && activityType !== ActivityType.SPLIT) {
    errors.currency = [localMessage("activity:validation.currency_is_required")];
  }

  if (!draft.accountId) {
    errors.accountId = [localMessage("activity:validation.account_is_required")];
  }

  const accountType = draft.accountId ? accountTypeById?.get(draft.accountId) : undefined;
  const allowedActivityTypes = new Set(getAllowedActivityTypesForAccountType(accountType));
  if (
    accountType === AccountType.CREDIT_CARD &&
    activityType &&
    !allowedActivityTypes.has(activityType as ActivityType)
  ) {
    errors.activityType = [
      ...(errors.activityType ?? []),
      localMessage("activity:validation.credit_card_types"),
    ];
  }

  // Trade activities (BUY/SELL)
  if (activityType === ActivityType.BUY || activityType === ActivityType.SELL) {
    if (!draft.symbol) {
      errors.symbol = [localMessage("activity:validation.symbol_is_required_for_trade_activities")];
    }
    if (!hasPositiveValue(draft.quantity)) {
      errors.quantity = [localMessage("activity:validation.quantity_must_be_greater_than_0")];
    }
    // A buy at an explicit price of 0 is shares received free, such as
    // Indian bonus shares (cost 0, acquired on the allotment date).
    const freeBuy = activityType === ActivityType.BUY && isExplicitZero(draft.unitPrice);
    if (!hasPositiveValue(draft.unitPrice) && !freeBuy) {
      errors.unitPrice = [localMessage("activity:validation.unit_price_must_be_greater_than_0")];
    }
  }

  // DIVIDEND validation
  if (activityType === ActivityType.DIVIDEND) {
    if (subtype === ACTIVITY_SUBTYPES.DRIP) {
      // DRIP: cash dividend → reinvested as BUY of same ticker
      // Needs: symbol, quantity, and either amount or unit price.
      if (!draft.symbol) {
        errors.symbol = [localMessage("activity:validation.symbol_is_required_for_drip_dividends")];
      }
      if (!hasPositiveValue(draft.quantity)) {
        errors.quantity = [
          localMessage("activity:validation.quantity_is_required_for_drip_shares_received"),
        ];
      }
      if (!hasNonZeroValue(draft.amount) && !hasPositiveValue(draft.unitPrice)) {
        errors.unitPrice = [
          localMessage(
            "activity:validation.either_amount_or_unit_price_is_required_for_drip_dividends",
          ),
        ];
      }
    } else if (subtype === ACTIVITY_SUBTYPES.DIVIDEND_IN_KIND) {
      // DIVIDEND_IN_KIND: dividend paid as additional units of the same asset
      // Needs: symbol, quantity, and either amount or unit price.
      if (!draft.symbol) {
        errors.symbol = [
          localMessage("activity:validation.symbol_is_required_for_dividend_in_kind_activities"),
        ];
      }
      if (!hasPositiveValue(draft.quantity)) {
        errors.quantity = [
          localMessage(
            "activity:validation.quantity_is_required_for_dividend_in_kind_shares_received",
          ),
        ];
      }
      if (!hasNonZeroValue(draft.amount) && !hasPositiveValue(draft.unitPrice)) {
        errors.unitPrice = [
          localMessage(
            "activity:validation.either_amount_or_unit_price_is_required_for_dividend_in_kind",
          ),
        ];
      }
    } else {
      // Regular cash dividend - amount is required
      if (!hasNonZeroValue(draft.amount)) {
        errors.amount = [
          localMessage("activity:validation.amount_is_required_for_dividend_activities"),
        ];
      }
    }
  }

  // INTEREST validation
  if (activityType === ActivityType.INTEREST) {
    // STAKING_REWARD - needs quantity (tokens received) and may have unit price
    if (subtype === ACTIVITY_SUBTYPES.STAKING_REWARD) {
      if (!draft.symbol) {
        errors.symbol = [
          localMessage("activity:validation.symbol_is_required_for_staking_rewards"),
        ];
      }
      if (!hasPositiveValue(draft.quantity)) {
        errors.quantity = [
          localMessage(
            "activity:validation.quantity_is_required_for_staking_rewards_tokens_received",
          ),
        ];
      }
      if (!hasNonZeroValue(draft.amount) && !hasPositiveValue(draft.unitPrice)) {
        errors.unitPrice = [
          localMessage(
            "activity:validation.either_amount_or_unit_price_is_required_for_staking_rewards",
          ),
        ];
      }
    } else {
      // Regular interest - amount is required
      if (!hasNonZeroValue(draft.amount)) {
        errors.amount = [
          localMessage("activity:validation.amount_is_required_for_interest_activities"),
        ];
      }
    }
  }

  // DEPOSIT/WITHDRAWAL - amount is required
  if (activityType === ActivityType.DEPOSIT || activityType === ActivityType.WITHDRAWAL) {
    if (!hasNonZeroValue(draft.amount)) {
      errors.amount = [
        localMessage("activity:validation.amount_is_required_for_deposit_withdrawal_activities"),
      ];
    }
  }

  // FEE validation - either fee or amount required
  if (activityType === ActivityType.FEE) {
    const hasFee = hasPositiveValue(draft.fee);
    const hasAmount = hasPositiveValue(draft.amount);
    if (!hasFee && !hasAmount) {
      errors.fee = [localMessage("activity:validation.fee_or_amount")];
    }
  }

  // TAX validation - amount is required
  if (activityType === ActivityType.TAX) {
    const hasFee = hasPositiveValue(draft.fee);
    const hasAmount = hasPositiveValue(draft.amount);
    if (!hasFee && !hasAmount) {
      errors.amount = [localMessage("activity:validation.amount_or_fee")];
    }
  }

  // TRANSFER_IN/TRANSFER_OUT - amount or quantity required
  if (activityType === ActivityType.TRANSFER_IN || activityType === ActivityType.TRANSFER_OUT) {
    const hasAmount = hasPositiveValue(draft.amount);
    const hasQuantity = hasPositiveValue(draft.quantity);
    if (!hasAmount && !hasQuantity) {
      errors.amount = [localMessage("activity:validation.amount_or_quantity")];
    }
  }

  // SPLIT validation
  if (activityType === ActivityType.SPLIT) {
    if (!draft.symbol) {
      errors.symbol = [localMessage("activity:validation.symbol_is_required_for_split_activities")];
    }
    if (!hasPositiveValue(draft.amount)) {
      errors.amount = [
        localMessage("activity:validation.amount_split_ratio_must_be_greater_than_0"),
      ];
    }
  }

  // CREDIT validation
  if (activityType === ActivityType.CREDIT) {
    if (!hasNonZeroValue(draft.amount)) {
      errors.amount = [
        localMessage("activity:validation.amount_is_required_for_credit_activities"),
      ];
    }
  }

  // Determine status
  const hasErrors = Object.keys(errors).length > 0;
  const hasWarnings = Object.keys(warnings).length > 0;

  let status: DraftActivityStatus = "valid";
  if (hasErrors) {
    status = "error";
  } else if (hasWarnings) {
    status = "warning";
  }

  const localErrorMessages: LocalDraftErrorMessages = Object.fromEntries(
    Object.entries(errors).map(([field, messages]) => [
      field,
      messages.map((originalMessage) => ({
        key: localKeys.get(originalMessage)!,
        originalMessage,
      })),
    ]),
  );
  return { status, errors, warnings, localErrorMessages };
}
/**
 * Create DraftActivity objects from parsed CSV data and mapping
 */
export function createDraftActivities(
  parsedRows: string[][],
  headers: string[],
  mapping: {
    fieldMappings: Record<string, string | string[]>;
    activityMappings: Record<string, string[]>;
    symbolMappings: Record<string, string>;
    accountMappings: Record<string, string>;
    symbolMappingMeta?: Record<
      string,
      {
        exchangeMic?: string;
        symbolName?: string;
        quoteCcy?: string;
        instrumentType?: string;
        quoteMode?: string;
        providerId?: string;
        providerSymbol?: string;
      }
    >;
  },
  parseConfig: {
    dateFormat: string;
    decimalSeparator: string;
    thousandsSeparator: string;
    defaultCurrency: string;
  },
  defaultAccountId: string,
  validAccountIds?: Set<string>,
  accountTypeById?: Map<string, string>,
  options?: {
    importProfile?: ActivityImportProfile;
    skippedRowIndexes?: readonly number[];
  },
): DraftActivity[] {
  const { fieldMappings, activityMappings, symbolMappings, accountMappings, symbolMappingMeta } =
    mapping;
  const skippedRows = new Set(options?.skippedRowIndexes);
  const { dateFormat, decimalSeparator, thousandsSeparator, defaultCurrency } = parseConfig;

  // Create header index lookup
  const headerIndex: Record<string, number> = {};
  headers.forEach((header, idx) => {
    headerIndex[header] = idx;
  });

  // Get column value — supports fallback columns when mapping is an array
  const getColumnValue = (row: string[], field: ImportFormat): string | undefined => {
    const csvHeader = fieldMappings[field];
    if (!csvHeader) return undefined;

    if (Array.isArray(csvHeader)) {
      for (const h of csvHeader) {
        const idx = headerIndex[h];
        if (idx !== undefined) {
          const val = row[idx]?.trim();
          if (val) return val;
        }
      }
      return undefined;
    }

    const idx = headerIndex[csvHeader];
    if (idx === undefined) return undefined;
    return row[idx];
  };

  // Numeric dates are ambiguous per row but usually not per column: one
  // "26/06/2026" among them fixes the day/month order for every other row.
  const dateOrder =
    dateFormat === "auto"
      ? (detectDateOrder(parsedRows.map((row) => getColumnValue(row, ImportFormat.DATE) ?? "")) ??
        undefined)
      : undefined;

  const drafts = parsedRows.flatMap((row, rowIndex): DraftActivity[] => {
    // Rows skipped in the mapping step are left out, keeping later rows' indexes
    if (skippedRows.has(rowIndex)) return [];

    // Extract raw values from CSV
    const rawDate = getColumnValue(row, ImportFormat.DATE);
    const rawType = getColumnValue(row, ImportFormat.ACTIVITY_TYPE);

    // Skip rows mapped to SKIP
    const preCheckType = mapActivityType(rawType, activityMappings);
    if (preCheckType === ACTIVITY_SKIP) return [];
    const ignoresAssetFields =
      options?.importProfile && isTransactionImportProfile(options.importProfile);
    const rawSymbol = ignoresAssetFields ? undefined : getColumnValue(row, ImportFormat.SYMBOL);
    const rawIsin = ignoresAssetFields ? undefined : getColumnValue(row, ImportFormat.ISIN);
    const rawQuantity = ignoresAssetFields ? undefined : getColumnValue(row, ImportFormat.QUANTITY);
    const rawUnitPrice = ignoresAssetFields
      ? undefined
      : getColumnValue(row, ImportFormat.UNIT_PRICE);
    const rawAmount = getColumnValue(row, ImportFormat.AMOUNT);
    const rawCurrency = getColumnValue(row, ImportFormat.CURRENCY);
    const rawFee = getColumnValue(row, ImportFormat.FEE);
    const rawTax = getColumnValue(row, ImportFormat.TAX);
    const rawComment = getColumnValue(row, ImportFormat.COMMENT);
    const rawAccount = getColumnValue(row, ImportFormat.ACCOUNT);
    const rawFxRate = getColumnValue(row, ImportFormat.FX_RATE);
    const rawSubtype = getColumnValue(row, ImportFormat.SUBTYPE);
    const rawInstrumentType = ignoresAssetFields
      ? undefined
      : getColumnValue(row, ImportFormat.INSTRUMENT_TYPE);

    // Parse and normalize values
    const activityDate = parseDateValue(rawDate, dateFormat, dateOrder);
    const signedAmount = parseSignedNumericValue(rawAmount, decimalSeparator, thousandsSeparator);
    const signedQuantity = parseSignedNumericValue(
      rawQuantity,
      decimalSeparator,
      thousandsSeparator,
    );
    const mappedActivityType = mapActivityType(rawType, activityMappings);
    const signedTradeType = inferSignedTradeType(rawType, rawSubtype, signedQuantity, signedAmount);
    const rawTypePositionIntentType = inferTradeTypeFromPositionIntentSubtype(rawType);
    const signedFxTransferType = inferSignedFxTransferType(rawType, signedAmount);
    const signedCashMovementType = inferSignedCashMovementType(
      rawType,
      signedAmount,
      mappedActivityType,
    );
    const signedSecurityTransferType = inferSignedSecurityTransferType(
      rawType,
      signedQuantity,
      signedAmount,
    );
    const activityType =
      signedTradeType ??
      rawTypePositionIntentType ??
      signedFxTransferType ??
      signedCashMovementType ??
      signedSecurityTransferType ??
      mappedActivityType;
    const {
      symbol: mappedSymbol,
      exchangeMic: mappedExchangeMic,
      symbolName: mappedSymbolName,
      quoteCcy: mappedQuoteCcy,
      instrumentType: mappedInstrumentType,
      quoteMode: mappedQuoteMode,
      providerId: mappedProviderId,
      providerSymbol: mappedProviderSymbol,
    } = withNpsDefaults(
      mapSymbol(rawSymbol, symbolMappings, symbolMappingMeta),
      rawSymbol,
      rawAccount,
      symbolMappingMeta,
    );

    // Parse typed symbol prefixes (e.g., "bond:US037833DU14")
    const { symbol: prefixParsedSymbol, instrumentType: prefixInstrumentType } =
      splitInstrumentPrefixedSymbol(mappedSymbol);
    const symbol = prefixParsedSymbol;

    // Normalize instrument type: explicit CSV column > prefix > symbol mapping meta
    const normalizedCsvInstrumentType = normalizeInstrumentType(rawInstrumentType);
    const resolvedInstrumentType =
      normalizedCsvInstrumentType || prefixInstrumentType || mappedInstrumentType;
    const quantity = parseNumericValue(rawQuantity, decimalSeparator, thousandsSeparator);
    const unitPrice = parseNumericValue(rawUnitPrice, decimalSeparator, thousandsSeparator);
    let amount = parseNumericValue(rawAmount, decimalSeparator, thousandsSeparator);
    const rawCurrencyValue = rawCurrency?.trim();
    const currency = rawCurrencyValue || defaultCurrency;
    const currencySource = rawCurrencyValue ? "csv" : "default";
    const assetResolutionCurrency = rawCurrencyValue || undefined;
    const fee = parseNumericValue(rawFee, decimalSeparator, thousandsSeparator);
    let tax = parseNumericValue(rawTax, decimalSeparator, thousandsSeparator);
    const comment = rawComment?.trim();
    const fxRate = parseNumericValue(rawFxRate, decimalSeparator, thousandsSeparator);
    const signedFxSubtype = signedFxTransferType
      ? normalizeSignAwareActivityLabel(rawType)
      : undefined;
    const rawTypePositionIntentSubtype = rawTypePositionIntentType ? rawType : undefined;
    const trimmedRawSubtype = rawSubtype?.trim();
    const normalizedSubtype = trimmedRawSubtype || rawTypePositionIntentSubtype || signedFxSubtype;
    const normalizedRawType = normalizeSignAwareActivityLabel(rawType);
    const normalizedRawSubtype = normalizeSignAwareActivityLabel(rawSubtype);
    const inferredCreditSubtype =
      activityType !== ActivityType.CREDIT
        ? undefined
        : REIMBURSEMENT_LABELS.has(normalizedRawType) ||
            REIMBURSEMENT_LABELS.has(normalizedRawSubtype)
          ? ACTIVITY_SUBTYPES.REIMBURSEMENT
          : REFUND_LABELS.has(normalizedRawType) || REFUND_LABELS.has(normalizedRawSubtype)
            ? ACTIVITY_SUBTYPES.REFUND
            : REBATE_LABELS.has(normalizedRawType) || REBATE_LABELS.has(normalizedRawSubtype)
              ? ACTIVITY_SUBTYPES.REBATE
              : undefined;
    const canonicalSubtype =
      normalizedSubtype && normalizedSubtype.toUpperCase() !== activityType
        ? canonicalizeActivitySubtype(activityType ?? "", normalizedSubtype)
        : undefined;
    const subtype = inferredCreditSubtype ?? canonicalSubtype;

    // Resolve account ID: use CSV account mapping, or fall back to default
    let accountId = accountMappings[""] || defaultAccountId;
    if (rawAccount?.trim()) {
      const rawAccountId = rawAccount.trim();
      const mappedAccount =
        accountMappings[rawAccountId] ?? accountMappings[rawAccountId.toLowerCase()];
      if (mappedAccount) {
        accountId = mappedAccount;
      } else if (!validAccountIds || validAccountIds.has(rawAccountId)) {
        accountId = rawAccountId;
      }
    }

    // For cash-like activities, some brokers (e.g. Schwab) put the dollar value
    // in the Quantity column instead of Amount.
    if (
      activityType === ActivityType.TAX &&
      !hasPositiveValue(amount) &&
      !hasPositiveValue(fee) &&
      hasPositiveValue(tax)
    ) {
      amount = tax;
      tax = undefined;
    }
    const resolved = resolveCashActivityFields(activityType, quantity, amount, unitPrice, subtype);

    // Infer boundary semantics for transfers and cash-account expense reversals.
    const isTransfer =
      activityType === ActivityType.TRANSFER_IN || activityType === ActivityType.TRANSFER_OUT;
    const accountType = accountTypeById?.get(accountId);
    const isExternal = isTransfer
      ? signedFxTransferType
        ? false
        : !rawType?.trim().toUpperCase().includes("INTERNAL")
      : inferExpenseReversalBoundary(activityType, subtype, accountType, rawType, rawSubtype);
    const boundaryInference = hasExpenseReversalInference(
      activityType,
      subtype,
      rawType,
      rawSubtype,
    )
      ? "expense-reversal"
      : undefined;

    // Create draft object
    const draft: Partial<DraftActivity> = {
      rowIndex,
      rawRow: row,
      activityDate,
      activityType,
      symbol,
      isin: rawIsin?.trim() || undefined,
      exchangeMic: mappedExchangeMic,
      symbolName: mappedSymbolName,
      quoteCcy: mappedQuoteCcy,
      instrumentType: resolvedInstrumentType,
      quoteMode: mappedQuoteMode,
      providerId: mappedProviderId,
      providerSymbol: mappedProviderSymbol,
      assetCandidateKey:
        symbol && activityType
          ? buildImportAssetCandidateKey({
              accountId,
              symbol,
              instrumentType: resolvedInstrumentType,
              quoteMode: mappedQuoteMode,
              quoteCcy: mappedQuoteCcy || assetResolutionCurrency,
              exchangeMic: mappedExchangeMic,
              isin: rawIsin?.trim() || undefined,
            })
          : undefined,
      quantity: resolved.quantity,
      unitPrice,
      // A free buy (bonus shares) has a total of 0; without it the import
      // would hold the row back for review as having no total.
      amount:
        activityType === ActivityType.BUY &&
        isExplicitZero(unitPrice) &&
        hasPositiveValue(resolved.quantity) &&
        (resolved.amount == null || resolved.amount === "")
          ? "0"
          : resolved.amount,
      currency,
      currencySource,
      fee,
      tax,
      fxRate,
      subtype,
      isExternal,
      boundaryInference,
      accountId,
      comment,
      isEdited: false,
    };

    // Validate and get status
    const validation = validateDraft(draft, accountTypeById);

    return [
      {
        ...draft,
        status: validation.status,
        errors: validation.errors,
        localErrorMessages: validation.localErrorMessages,
        warnings: validation.warnings,
      } as DraftActivity,
    ];
  });
  return holdBackNpsOpenings(
    pairCorporateActionConversions(
      drafts,
      (draft) => getColumnValue(draft.rawRow, ImportFormat.ACTIVITY_TYPE),
      accountTypeById,
    ),
  );
}

/**
 * `Particulars` the NPS statement reader gives the row standing for a
 * statement's opening units (see `NPS_OPENING_PARTICULARS` in the parser).
 */
export const NPS_OPENING_COMMENT = "Opening balance (estimated cost)";

export const NPS_OPENING_SKIP_REASON = "NPS opening balance";

export function isNpsOpeningDraft(draft: Pick<DraftActivity, "comment">): boolean {
  return draft.comment?.trim() === NPS_OPENING_COMMENT;
}

/**
 * An NPS statement's opening units are already in the account when earlier
 * statements were imported, so their rows start out left out. The review
 * step offers to include them when the account lacks the units.
 */
function holdBackNpsOpenings(drafts: DraftActivity[]): DraftActivity[] {
  return drafts.map((draft) =>
    isNpsOpeningDraft(draft) && draft.status !== "error"
      ? { ...draft, status: "skipped", skipReason: NPS_OPENING_SKIP_REASON }
      : draft,
  );
}

/** Labels the CDSL e-CAS parser writes for corporate-action demat movements. */
export const CORPORATE_ACTION_CREDIT_LABEL = "CORPORATE ACTION CREDIT";
export const CORPORATE_ACTION_DEBIT_LABEL = "CORPORATE ACTION DEBIT";

/**
 * Whether a raw activity label is a corporate-action leg (a depository's
 * ISIN-change debit or credit, or a mutual fund merger's switch-out or
 * switch-in). The review step pairs these into conversions, so they need no
 * type mapping; a type mapped for one only applies when it stays unpaired.
 */
export function isCorporateActionLabel(value: string | undefined): boolean {
  const label = value?.trim().toUpperCase();
  return (
    label === CORPORATE_ACTION_DEBIT_LABEL ||
    label === CORPORATE_ACTION_CREDIT_LABEL ||
    label === SEGREGATION_DEBIT_LABEL ||
    label === SEGREGATION_CREDIT_LABEL
  );
}

/**
 * Labels the CAMS / KFintech CAS parser writes for a mutual fund's segregated
 * portfolio: the main scheme's units it was carved out of (with the share of
 * their cost that moves as the price) and the segregated units.
 */
export const SEGREGATION_DEBIT_LABEL = "SEGREGATION DEBIT";
export const SEGREGATION_CREDIT_LABEL = "SEGREGATION CREDIT";

/**
 * A segregated portfolio (a fund's "side pocket") is carved out of the main
 * scheme: each unit held gets a segregated unit with the same purchase date
 * (Section 2(42A)) and a share of the unit's cost (Section 49(2AG)). That is
 * a demerger, so a debit and a credit of one account and day become one
 * (SPIN_OFF_OUT with the share as its price, and SPIN_OFF_IN, sharing a group
 * id). A fund house can carve out several schemes on one day, so a debit
 * pairs with the credit of the same fund house and the same units (one
 * segregated unit per main unit), the first after it when several match, as
 * the parser writes each debit just before its credit. A credit left alone,
 * with no type mapped, becomes a buy at a price of 0; a debit left alone
 * carries nothing and is skipped.
 */
function pairSegregations(
  drafts: DraftActivity[],
  label: (draft: DraftActivity) => string | undefined,
  accountTypeById?: Map<string, string>,
): DraftActivity[] {
  const groups = new Map<string, { debits: number[]; credits: number[] }>();
  drafts.forEach((draft, index) => {
    if (draft.status === "skipped" || !draft.isin) return;
    const kind = label(draft);
    if (kind !== SEGREGATION_DEBIT_LABEL && kind !== SEGREGATION_CREDIT_LABEL) return;
    if (!hasPositiveValue(draft.quantity)) return;
    const key = `${draft.accountId}|${String(draft.activityDate)}`;
    const group = groups.get(key) ?? { debits: [], credits: [] };
    (kind === SEGREGATION_DEBIT_LABEL ? group.debits : group.credits).push(index);
    groups.set(key, group);
  });
  if (groups.size === 0) return drafts;

  const result = [...drafts];
  const revalidate = (index: number, draft: Partial<DraftActivity>) => {
    const validation = validateDraft(draft, accountTypeById);
    result[index] = {
      ...draft,
      status: validation.status,
      errors: validation.errors,
      localErrorMessages: validation.localErrorMessages,
      warnings: validation.warnings,
    } as DraftActivity;
  };
  const isinOf = (index: number) => drafts[index].isin!.trim().toUpperCase();
  const issuerOf = (index: number) => isinOf(index).slice(0, 7);
  const sameUnits = (a: number, b: number) =>
    Math.abs(Number(drafts[a].quantity) - Number(drafts[b].quantity)) <= 0.001;
  for (const { debits, credits } of groups.values()) {
    const openCredits = [...credits];
    const unpairedDebits: number[] = [];
    for (const debit of debits) {
      const matches = openCredits.filter(
        (credit) =>
          issuerOf(credit) === issuerOf(debit) &&
          isinOf(credit) !== isinOf(debit) &&
          sameUnits(debit, credit),
      );
      const credit =
        matches.length === 1 ? matches[0] : (matches.find((c) => c > debit) ?? matches[0]);
      if (credit === undefined) {
        unpairedDebits.push(debit);
        continue;
      }
      openCredits.splice(openCredits.indexOf(credit), 1);
      const groupId = [
        "cas-seg",
        drafts[debit].accountId,
        String(drafts[debit].activityDate).slice(0, 10),
        isinOf(debit),
        isinOf(credit),
      ].join(":");
      const share = Number(drafts[debit].unitPrice);
      revalidate(debit, {
        ...drafts[debit],
        activityType: ActivityType.ADJUSTMENT,
        subtype: ACTIVITY_SUBTYPES.SPIN_OFF_OUT,
        sourceGroupId: groupId,
        unitPrice: Number.isFinite(share) && share >= 0 && share < 1 ? String(share) : "0",
        amount: undefined,
        fee: undefined,
        tax: undefined,
      });
      revalidate(credit, {
        ...drafts[credit],
        activityType: ActivityType.ADJUSTMENT,
        subtype: ACTIVITY_SUBTYPES.SPIN_OFF_IN,
        sourceGroupId: groupId,
        unitPrice: undefined,
        amount: undefined,
        fee: undefined,
        tax: undefined,
      });
    }
    for (const credit of openCredits) {
      if (drafts[credit].activityType) continue;
      revalidate(credit, {
        ...drafts[credit],
        activityType: ActivityType.BUY,
        unitPrice: "0",
        amount: "0",
        fee: undefined,
        tax: undefined,
      });
    }
    for (const debit of unpairedDebits) {
      if (drafts[debit].activityType) continue;
      result[debit] = {
        ...drafts[debit],
        status: "skipped",
        skipReason: "Segregated portfolio with no matching units",
      } as DraftActivity;
    }
  }
  return result;
}

/** Issuer part of an Indian ISIN (country, issuer type and issuer code). */
function indianIssuerCode(isin: string | undefined): string | undefined {
  const value = isin?.trim().toUpperCase();
  return value && /^IN[A-Z0-9]{10}$/.test(value) ? value.slice(0, 7) : undefined;
}

/**
 * A depository statement shows a split, consolidation, face-value change or
 * merger that changes the ISIN as a debit of the old ISIN and a credit of the
 * new one, with no price. Imported as two unrelated rows they lose the
 * purchase cost and date, so each debit and credit that belong together
 * become one conversion (two ADJUSTMENT rows, CONVERSION_OUT and
 * CONVERSION_IN, sharing a group id), which carries cost and date to the new
 * ISIN.
 *
 * A mutual fund CAS shows a scheme merger the same way: a switch-out of the
 * merged scheme and a switch-in of the surviving one, for the same value.
 * That is not a sale (Section 47(xviii)): cost and purchase dates carry over.
 *
 * Rows pair only within one account and day, for different ISINs. A debit
 * and a credit of the same issuer pair first, by value when the issuer has
 * several on that day (one fund house merging several schemes at once); if
 * exactly one debit and one credit are then left, they pair too (a merger
 * into another company) unless the user mapped a type for either row. A type
 * the user mapped for these labels otherwise applies only to rows left
 * unpaired. Rows left over (a buyback or redemption debit, a
 * demerger credit) stay as they are, except an unmapped credit the statement
 * calls a bonus, which becomes a buy at a price of 0.
 */
export function pairCorporateActionConversions(
  input: DraftActivity[],
  rawTypeOf: (draft: DraftActivity) => string | undefined,
  accountTypeById?: Map<string, string>,
): DraftActivity[] {
  const label = (draft: DraftActivity) => rawTypeOf(draft)?.trim().toUpperCase();
  const drafts = pairSegregations(input, label, accountTypeById);
  // The value moved, from the amount or else units × price.
  const valueOf = (draft: DraftActivity): number | undefined => {
    const amount = Number(draft.amount);
    const value =
      Number.isFinite(amount) && amount > 0
        ? amount
        : Number(draft.quantity) * Number(draft.unitPrice);
    return Number.isFinite(value) && value > 0 ? value : undefined;
  };
  // Legs of one merger agree to within rounding: units are rounded to three
  // decimals and amounts to paise, so allow a paisa or 0.01% of the value.
  const sameValue = (a: number | undefined, b: number | undefined) =>
    a !== undefined && b !== undefined && Math.abs(a - b) <= Math.max(0.01, a * 0.0001);
  const groups = new Map<string, { debits: number[]; credits: number[] }>();
  drafts.forEach((draft, index) => {
    if (draft.status === "skipped" || !draft.isin) return;
    const kind = label(draft);
    if (kind !== CORPORATE_ACTION_DEBIT_LABEL && kind !== CORPORATE_ACTION_CREDIT_LABEL) return;
    if (!hasPositiveValue(draft.quantity)) return;
    const key = `${draft.accountId}|${String(draft.activityDate)}`;
    const group = groups.get(key) ?? { debits: [], credits: [] };
    (kind === CORPORATE_ACTION_DEBIT_LABEL ? group.debits : group.credits).push(index);
    groups.set(key, group);
  });

  const pairs: [number, number][] = [];
  for (const { debits, credits } of groups.values()) {
    const isinOf = (index: number) => drafts[index].isin!.trim().toUpperCase();
    const openDebits = [...debits];
    const openCredits = [...credits];
    for (const debit of debits) {
      const issuer = indianIssuerCode(drafts[debit].isin);
      if (!issuer) continue;
      const sameIssuer = openCredits.filter(
        (credit) =>
          indianIssuerCode(drafts[credit].isin) === issuer && isinOf(credit) !== isinOf(debit),
      );
      const debitsOfIssuer = openDebits.filter(
        (other) => indianIssuerCode(drafts[other].isin) === issuer,
      );
      let credit: number | undefined;
      if (sameIssuer.length === 1 && debitsOfIssuer.length === 1) {
        credit = sameIssuer[0];
      } else {
        // Several legs of one issuer on a day: a merger moves the same value
        // out and in, so a debit pairs with the one credit of equal value
        // when no other debit has that value.
        const value = valueOf(drafts[debit]);
        if (value === undefined) continue;
        const creditsOfValue = sameIssuer.filter((other) =>
          sameValue(valueOf(drafts[other]), value),
        );
        const debitsOfValue = debitsOfIssuer.filter((other) =>
          sameValue(valueOf(drafts[other]), value),
        );
        if (creditsOfValue.length === 1 && debitsOfValue.length === 1) credit = creditsOfValue[0];
      }
      if (credit === undefined) continue;
      pairs.push([debit, credit]);
      openDebits.splice(openDebits.indexOf(debit), 1);
      openCredits.splice(openCredits.indexOf(credit), 1);
    }
    // The cross-issuer fallback has no issuer to go on, so a type the user
    // mapped keeps the row out of it (a buyback debit mapped to SELL next to
    // a demerger credit is no merger).
    if (
      openDebits.length === 1 &&
      openCredits.length === 1 &&
      !drafts[openDebits[0]].activityType &&
      !drafts[openCredits[0]].activityType &&
      isinOf(openDebits[0]) !== isinOf(openCredits[0])
    ) {
      pairs.push([openDebits[0], openCredits[0]]);
    }
  }
  // A bonus is a credit of the shares already held, with nothing debited: it
  // becomes a buy at a price of 0 on the allotment date (cost nil, held from
  // that day), which is how Indian tax treats bonus shares.
  const paired = new Set(pairs.flat());
  const bonuses: number[] = [];
  for (const { credits } of groups.values()) {
    for (const credit of credits) {
      if (
        !paired.has(credit) &&
        !drafts[credit].activityType &&
        /BONUS/i.test(drafts[credit].comment ?? "")
      ) {
        bonuses.push(credit);
      }
    }
  }
  if (pairs.length === 0 && bonuses.length === 0) return drafts;

  const result = [...drafts];
  for (const index of bonuses) {
    const draft: Partial<DraftActivity> = {
      ...drafts[index],
      activityType: ActivityType.BUY,
      unitPrice: "0",
      amount: "0",
      fee: undefined,
      tax: undefined,
    };
    const validation = validateDraft(draft, accountTypeById);
    result[index] = {
      ...draft,
      status: validation.status,
      errors: validation.errors,
      localErrorMessages: validation.localErrorMessages,
      warnings: validation.warnings,
    } as DraftActivity;
  }
  for (const [debit, credit] of pairs) {
    const leaving = drafts[debit];
    const arriving = drafts[credit];
    const groupId = [
      "cas-ca",
      leaving.accountId,
      String(leaving.activityDate).slice(0, 10),
      leaving.isin!.trim().toUpperCase(),
      arriving.isin!.trim().toUpperCase(),
    ].join(":");
    for (const [index, subtype] of [
      [debit, ACTIVITY_SUBTYPES.CONVERSION_OUT],
      [credit, ACTIVITY_SUBTYPES.CONVERSION_IN],
    ] as const) {
      const draft: Partial<DraftActivity> = {
        ...drafts[index],
        activityType: ActivityType.ADJUSTMENT,
        subtype,
        sourceGroupId: groupId,
        unitPrice: undefined,
        amount: undefined,
        fee: undefined,
        tax: undefined,
      };
      const validation = validateDraft(draft, accountTypeById);
      result[index] = {
        ...draft,
        status: validation.status,
        errors: validation.errors,
        localErrorMessages: validation.localErrorMessages,
        warnings: validation.warnings,
      } as DraftActivity;
    }
  }
  return result;
}

function wellFormedIsin(value: string | undefined): string | undefined {
  const isin = value?.trim().toUpperCase();
  return isin && /^[A-Z]{2}[A-Z0-9]{9}\d$/.test(isin) ? isin : undefined;
}

export function draftToActivityImport(draft: DraftActivity): ActivityImport {
  const activityType = draft.activityType?.trim().toUpperCase();
  const subtype = canonicalizeActivitySubtype(draft.activityType ?? "", draft.subtype?.trim());
  const isTransfer =
    activityType === ActivityType.TRANSFER_IN || activityType === ActivityType.TRANSFER_OUT;
  const isCredit = activityType === ActivityType.CREDIT;

  return {
    id: undefined,
    accountId: draft.accountId,
    assetId: draft.assetId,
    currency: draft.currencySource === "default" ? "" : (draft.currency ?? ""),
    activityType: draft.activityType as ActivityImport["activityType"],
    date: draft.activityDate,
    symbol: draft.symbol ?? "",
    symbolName: draft.symbolName,
    amount: draft.amount,
    quantity: draft.quantity,
    unitPrice: draft.unitPrice,
    fee: draft.fee,
    tax: draft.tax,
    fxRate: draft.fxRate,
    subtype: subtype && subtype.toUpperCase() !== activityType ? subtype : undefined,
    exchangeMic: draft.exchangeMic,
    quoteCcy: draft.quoteCcy,
    instrumentType: draft.instrumentType,
    quoteMode: draft.quoteMode as ActivityImport["quoteMode"],
    providerId: draft.providerId,
    providerSymbol: draft.providerSymbol,
    // The backend keeps a row's ISIN on its asset (ClearTax 112A, AIS check)
    // and finds an existing asset by it on later imports. Send only a
    // well-formed one so a stray value never lands on an asset.
    isin: wellFormedIsin(draft.isin),
    errors: draft.errors,
    isValid:
      draft.status === "valid" ||
      draft.status === "warning" ||
      (draft.status === "duplicate" && !!draft.forceImport),
    lineNumber: draft.rowIndex + 1,
    isDraft: false,
    comment: draft.comment,
    sourceGroupId: draft.sourceGroupId,
    forceImport: draft.forceImport ?? false,
    isExternal: isTransfer || isCredit ? draft.isExternal : undefined,
  };
}
