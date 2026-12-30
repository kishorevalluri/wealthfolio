import { getQuoteHistory } from "@/adapters";
import { useHoldings } from "@/hooks/use-holdings";
import { QuoteMode } from "@/lib/constants";
import { invalidTypeError, requiredError } from "@/lib/zod-errors";
import { zodResolver } from "@hookform/resolvers/zod";
import { Spinner, useNumberFormatting } from "@wealthfolio/ui";
import { Alert, AlertDescription } from "@wealthfolio/ui/components/ui/alert";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import type { TFunction } from "i18next";
import { useMemo, useRef, useState } from "react";
import { FormProvider, useForm, type Resolver } from "react-hook-form";
import { useTranslation } from "react-i18next";
import { z } from "zod";
import {
  AccountSelect,
  createValidatedSubmit,
  DatePicker,
  FormSection,
  NotesInput,
  QuantityInput,
  SymbolSearch,
  type AccountSelectOption,
} from "./fields";
import { assetMetadataSchema } from "./schemas";
import { estimateDemergerCostShare } from "../../utils/demerger-cost-share";

// Translated message helper (see buy-form for rationale).
type MsgFn = TFunction | undefined;
const msg = (t: MsgFn, key: string, en: string) => (t ? t(key) : en);

const units = (t: MsgFn) =>
  z.coerce
    .number({
      error: invalidTypeError(
        msg(t, "activity:form.err_quantity_number", "Quantity must be a number."),
      ),
    })
    .positive({
      message: msg(t, "activity:form.err_quantity_gt_zero", "Quantity must be greater than 0."),
    });

/**
 * A conversion: units of one asset leave and units of another arrive, in one
 * account on one day, keeping their cost (engine rules R7.5). Saved as two
 * ADJUSTMENT rows, CONVERSION_OUT and CONVERSION_IN.
 *
 * With a cost share it is a demerger (rules R7.6): the "from" units stay, and
 * that percentage of their cost moves to the "to" units. Saved as SPIN_OFF_OUT
 * (unit price = the share, 0 to 1) and SPIN_OFF_IN.
 */
export const createConversionFormSchema = (t?: TFunction) =>
  z
    .object({
      accountId: z.string().min(1, {
        message: msg(t, "activity:form.err_select_account", "Please select an account."),
      }),
      activityDate: z.date({
        error: requiredError(msg(t, "activity:form.err_select_date", "Please select a date.")),
      }),
      fromAssetId: z.string().min(1, {
        message: msg(t, "activity:form.err_select_symbol", "Please select a symbol."),
      }),
      fromExistingAssetId: z.string().nullable().optional(),
      fromQuantity: units(t),
      fromCurrency: z.string().nullable().optional(),
      fromExchangeMic: z.string().nullable().optional(),
      fromSymbolQuoteCcy: z.string().nullable().optional(),
      fromSymbolInstrumentType: z.string().nullable().optional(),
      fromAssetMetadata: assetMetadataSchema,
      // A custom asset's pricing (MANUAL), as the symbol search sets it.
      fromQuoteMode: z.enum([QuoteMode.MARKET, QuoteMode.MANUAL]).optional(),
      toAssetId: z.string().min(1, {
        message: msg(t, "activity:form.err_select_symbol", "Please select a symbol."),
      }),
      toExistingAssetId: z.string().nullable().optional(),
      toQuantity: units(t),
      toCurrency: z.string().nullable().optional(),
      toExchangeMic: z.string().nullable().optional(),
      toSymbolQuoteCcy: z.string().nullable().optional(),
      toSymbolInstrumentType: z.string().nullable().optional(),
      toAssetMetadata: assetMetadataSchema,
      toQuoteMode: z.enum([QuoteMode.MARKET, QuoteMode.MANUAL]).optional(),
      // Empty for a conversion; a percentage from 0 up to 100 for a demerger
      // (0 for a fund's segregated portfolio valued nil when created).
      costMovedPercent: z.preprocess(
        (value) => (value === "" || value === null ? undefined : value),
        z.coerce
          .number({
            error: invalidTypeError(
              msg(
                t,
                "activity:form.err_demerger_cost_share",
                "Enter a percentage between 0 and 100.",
              ),
            ),
          })
          .gte(0, {
            message: msg(
              t,
              "activity:form.err_demerger_cost_share",
              "Enter a percentage between 0 and 100.",
            ),
          })
          .lt(100, {
            message: msg(
              t,
              "activity:form.err_demerger_cost_share",
              "Enter a percentage between 0 and 100.",
            ),
          })
          .optional(),
      ),
      comment: z.string().optional().nullable(),
    })
    .refine(
      (data) => {
        const same = (a?: string | null, b?: string | null) =>
          (a ?? "").trim().toUpperCase() === (b ?? "").trim().toUpperCase();
        // Two existing assets differ by id, even with one symbol on two venues.
        if (data.fromExistingAssetId && data.toExistingAssetId) {
          return data.fromExistingAssetId !== data.toExistingAssetId;
        }
        return !(
          same(data.fromAssetId, data.toAssetId) && same(data.fromExchangeMic, data.toExchangeMic)
        );
      },
      {
        message: msg(
          t,
          "activity:form.err_conversion_same_asset",
          "Choose a different asset to convert into.",
        ),
        path: ["toAssetId"],
      },
    );

// English messages; used by tests and type inference.
export const conversionFormSchema = createConversionFormSchema();

export type ConversionFormValues = z.infer<typeof conversionFormSchema>;

interface ConversionFormProps {
  accounts: AccountSelectOption[];
  defaultValues?: Partial<ConversionFormValues>;
  onSubmit: (data: ConversionFormValues) => void | Promise<void>;
  onCancel?: () => void;
  isLoading?: boolean;
  isEditing?: boolean;
}

export function ConversionForm({
  accounts,
  defaultValues,
  onSubmit,
  onCancel,
  isLoading = false,
  isEditing = false,
}: ConversionFormProps) {
  const { t } = useTranslation(["activity"]);
  const formatting = useNumberFormatting();
  const schema = useMemo(() => createConversionFormSchema(t), [t]);

  const form = useForm<ConversionFormValues>({
    resolver: zodResolver(schema) as Resolver<ConversionFormValues>,
    mode: "onSubmit",
    defaultValues: {
      accountId: accounts.length === 1 ? accounts[0].value : "",
      activityDate: new Date(),
      fromAssetId: "",
      fromExistingAssetId: null,
      fromQuantity: undefined,
      toAssetId: "",
      toExistingAssetId: null,
      toQuantity: undefined,
      comment: null,
      ...defaultValues,
    },
  });

  const { watch } = form;
  const accountId = watch("accountId");
  const fromAssetId = watch("fromAssetId");
  const fromExistingAssetId = watch("fromExistingAssetId");
  const fromQuantity = watch("fromQuantity");

  // Today's holdings: a warning only, since the conversion may be dated in
  // the past. The engine decides when it folds, from the history.
  const { holdings, isLoading: isHoldingsLoading } = useHoldings({
    type: "account",
    accountId,
  });
  const heldQuantity = useMemo(() => {
    // An existing asset is found by id: one symbol can name two listings.
    const holding = fromExistingAssetId
      ? holdings.find(
          (h) => h.instrument?.id === fromExistingAssetId || h.id === fromExistingAssetId,
        )
      : fromAssetId
        ? holdings.find((h) => h.instrument?.symbol === fromAssetId)
        : undefined;
    const held = holding?.quantity ?? 0;
    const sameAsset = fromExistingAssetId
      ? fromExistingAssetId === defaultValues?.fromExistingAssetId
      : fromAssetId === defaultValues?.fromAssetId;
    const isSameEditedHolding = isEditing && accountId === defaultValues?.accountId && sameAsset;
    return isSameEditedHolding ? held + Math.abs(Number(defaultValues?.fromQuantity) || 0) : held;
  }, [
    holdings,
    fromAssetId,
    fromExistingAssetId,
    isEditing,
    accountId,
    defaultValues?.accountId,
    defaultValues?.fromAssetId,
    defaultValues?.fromExistingAssetId,
    defaultValues?.fromQuantity,
  ]);
  const quantity = Number(fromQuantity);
  const convertsMoreThanHeld =
    !isHoldingsLoading && !!fromAssetId && quantity > 0 && quantity > heldQuantity;

  // A demerger's cost share estimated from stored prices, for the user to
  // check against the company's announced ratio.
  // The note belongs to the inputs it was worked out for: it hides once they
  // change, and an answer that comes back after a change is dropped.
  const [estimateResult, setEstimateResult] = useState<{ key: string; note: string } | null>(null);
  const [isEstimating, setIsEstimating] = useState(false);
  const toExistingAssetId = watch("toExistingAssetId");
  const toQuantity = watch("toQuantity");
  const activityDate = watch("activityDate");
  const estimateDate = activityDate instanceof Date ? activityDate : new Date(activityDate);
  const estimateDay = Number.isNaN(estimateDate.getTime())
    ? ""
    : `${estimateDate.getFullYear()}-${String(estimateDate.getMonth() + 1).padStart(2, "0")}-${String(estimateDate.getDate()).padStart(2, "0")}`;
  const estimateKey = [
    fromExistingAssetId,
    toExistingAssetId,
    fromQuantity,
    toQuantity,
    estimateDay,
  ].join("|");
  const latestEstimateKey = useRef(estimateKey);
  latestEstimateKey.current = estimateKey;
  const estimateNote = estimateResult?.key === estimateKey ? estimateResult.note : null;
  const canEstimate =
    !!fromExistingAssetId &&
    !!toExistingAssetId &&
    Number(fromQuantity) > 0 &&
    Number(toQuantity) > 0 &&
    !!estimateDay;
  const estimateCostShare = async () => {
    if (!fromExistingAssetId || !toExistingAssetId) return;
    const key = estimateKey;
    const day = estimateDay;
    const setEstimateNote = (note: string) => {
      if (latestEstimateKey.current === key) setEstimateResult({ key, note });
    };
    setIsEstimating(true);
    setEstimateResult(null);
    try {
      const [parentQuotes, childQuotes] = await Promise.all([
        getQuoteHistory(fromExistingAssetId),
        getQuoteHistory(toExistingAssetId),
      ]);
      if (latestEstimateKey.current !== key) return;
      const estimate = estimateDemergerCostShare(
        parentQuotes,
        childQuotes,
        Number(fromQuantity),
        Number(toQuantity),
        day,
      );
      if (estimate) {
        form.setValue("costMovedPercent", estimate.percent, { shouldDirty: true });
        setEstimateNote(
          t("activity:form.demerger_estimate", {
            percent: formatting.formatDecimal(estimate.percent),
            date: estimate.priceDate,
          }),
        );
      } else {
        setEstimateNote(t("activity:form.demerger_estimate_none"));
      }
    } catch {
      setEstimateNote(t("activity:form.demerger_estimate_none"));
    } finally {
      setIsEstimating(false);
    }
  };

  const handleSubmit = createValidatedSubmit(form, async (data) => {
    await onSubmit(data);
  });

  return (
    <FormProvider {...form}>
      <form onSubmit={handleSubmit} className="space-y-4">
        <FormSection title={t("activity:form.section_conversion")}>
          <p className="text-muted-foreground text-sm">{t("activity:form.conversion_hint")}</p>
          <AccountSelect name="accountId" accounts={accounts} />
          <DatePicker name="activityDate" label={t("activity:field_date")} />
        </FormSection>

        <FormSection title={t("activity:form.section_conversion_from")}>
          <SymbolSearch
            name="fromAssetId"
            label={t("activity:form.label_symbol")}
            exchangeMicName="fromExchangeMic"
            quoteModeName="fromQuoteMode"
            isManualAsset={watch("fromQuoteMode") === QuoteMode.MANUAL}
            currencyName="fromCurrency"
            quoteCcyName="fromSymbolQuoteCcy"
            instrumentTypeName="fromSymbolInstrumentType"
            existingAssetIdName="fromExistingAssetId"
            assetMetadataName="fromAssetMetadata"
          />
          <QuantityInput name="fromQuantity" label={t("activity:form.label_quantity")} />
          {convertsMoreThanHeld && (
            <Alert variant="warning">
              <Icons.AlertTriangle />
              <AlertDescription>
                {t("activity:form.warn_converting_more_than_held", {
                  converting: formatting.formatDecimal(quantity),
                  available: formatting.formatDecimal(heldQuantity),
                })}
              </AlertDescription>
            </Alert>
          )}
        </FormSection>

        <FormSection title={t("activity:form.section_conversion_to")}>
          <SymbolSearch
            name="toAssetId"
            label={t("activity:form.label_symbol")}
            exchangeMicName="toExchangeMic"
            quoteModeName="toQuoteMode"
            isManualAsset={watch("toQuoteMode") === QuoteMode.MANUAL}
            currencyName="toCurrency"
            quoteCcyName="toSymbolQuoteCcy"
            instrumentTypeName="toSymbolInstrumentType"
            existingAssetIdName="toExistingAssetId"
            assetMetadataName="toAssetMetadata"
          />
          <QuantityInput name="toQuantity" label={t("activity:form.label_quantity")} />
          <QuantityInput
            name="costMovedPercent"
            label={t("activity:form.label_demerger_cost_share")}
            maxDecimalPlaces={4}
          />
          <p className="text-muted-foreground text-sm">{t("activity:form.demerger_hint")}</p>
          {canEstimate && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={estimateCostShare}
              disabled={isEstimating}
            >
              {isEstimating && <Spinner className="me-2 h-4 w-4" />}
              {t("activity:form.button_estimate_demerger_share")}
            </Button>
          )}
          {estimateNote && <p className="text-muted-foreground text-sm">{estimateNote}</p>}
        </FormSection>

        <NotesInput
          name="comment"
          label={t("activity:form.label_notes")}
          placeholder={t("activity:form.placeholder_note")}
        />

        <div className="flex justify-end gap-2">
          {onCancel && (
            <Button type="button" variant="outline" onClick={onCancel} disabled={isLoading}>
              {t("activity:cancel")}
            </Button>
          )}
          <Button type="submit" disabled={isLoading}>
            {isLoading && <Spinner className="me-2 h-4 w-4" />}
            {isEditing ? (
              <Icons.Check className="me-2 h-4 w-4" />
            ) : (
              <Icons.Plus className="me-2 h-4 w-4" />
            )}
            {isEditing
              ? t("activity:form.button_update")
              : t("activity:form.button_add_conversion")}
          </Button>
        </div>
      </form>
    </FormProvider>
  );
}
