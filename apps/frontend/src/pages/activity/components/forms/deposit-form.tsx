import { useSettings } from "@/hooks/use-settings";
import {
  AccountType,
  isProvidentFundAccountType,
  PROVIDENT_FUND_DEPOSIT_SUBTYPES as PF,
} from "@/lib/constants";
import {
  FormControl,
  FormField,
  FormItem,
  FormLabel,
  FormMessage,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@wealthfolio/ui";
import { invalidTypeError, requiredError } from "@/lib/zod-errors";
import { cryptoMoneyDecimals } from "@/lib/currency-decimals";
import { zodResolver } from "@hookform/resolvers/zod";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { FormProvider, useForm, type Resolver } from "react-hook-form";
import { z } from "zod";
import type { TFunction } from "i18next";
import { useActivityCurrency } from "../../hooks/use-activity-currency";
import {
  AccountSelect,
  AdvancedOptionsSection,
  AmountInput,
  createValidatedSubmit,
  DatePicker,
  FormSection,
  NotesInput,
  type AccountSelectOption,
} from "./fields";
import { Spinner } from "@wealthfolio/ui";

// Translated message helper (see buy-form for rationale).
type MsgFn = TFunction | undefined;
const msg = (t: MsgFn, key: string, en: string) => (t ? t(key) : en);

// Zod schema factory for DepositForm validation. `t` optional so the exported
// static schema keeps English messages (used by tests and type inference).
export const createDepositFormSchema = (t?: TFunction) =>
  z.object({
    accountId: z
      .string()
      .min(1, { message: msg(t, "activity:form.err_select_account", "Please select an account.") }),
    activityDate: z.date({
      error: requiredError(msg(t, "activity:form.err_select_date", "Please select a date.")),
    }),
    amount: z.coerce
      .number({
        error: invalidTypeError(
          msg(t, "activity:form.err_amount_number", "Amount must be a number."),
        ),
      })
      .min(0, {
        message: msg(t, "activity:form.err_amount_non_negative", "Amount must be non-negative."),
      }),
    comment: z.string().optional().nullable(),
    // Whose money an EPF/PPF deposit is (null for other accounts).
    subtype: z.string().optional().nullable(),
    // Advanced options
    currency: z
      .string({ error: msg(t, "activity:form.err_currency_required", "Currency is required.") })
      .min(1, { message: msg(t, "activity:form.err_currency_required", "Currency is required.") }),
    fxRate: z.coerce
      .number({
        error: invalidTypeError(
          msg(t, "activity:form.err_fxrate_number", "FX Rate must be a number."),
        ),
      })
      .positive({
        message: msg(t, "activity:form.err_fxrate_positive", "FX Rate must be positive."),
      })
      .optional()
      .nullable(),
  });

// Zod schema for DepositForm validation (English messages; used by tests).
export const depositFormSchema = createDepositFormSchema();

export type DepositFormValues = z.infer<typeof depositFormSchema>;

interface DepositFormProps {
  accounts: AccountSelectOption[];
  defaultValues?: Partial<DepositFormValues>;
  onSubmit: (data: DepositFormValues) => void | Promise<void>;
  onCancel?: () => void;
  isLoading?: boolean;
  isEditing?: boolean;
}

export function DepositForm({
  accounts,
  defaultValues,
  onSubmit,
  onCancel,
  isLoading = false,
  isEditing = false,
}: DepositFormProps) {
  const { t } = useTranslation(["activity"]);
  const { data: settings } = useSettings();
  const baseCurrency = settings?.baseCurrency;

  const schema = useMemo(() => createDepositFormSchema(t), [t]);

  // Compute initial account and currency for defaultValues
  const initialAccountId =
    defaultValues?.accountId ?? (accounts.length === 1 ? accounts[0].value : "");
  const initialAccount = accounts.find((a) => a.value === initialAccountId);
  const initialCurrency = defaultValues?.currency?.trim() || initialAccount?.currency;

  const form = useForm<DepositFormValues>({
    resolver: zodResolver(schema) as Resolver<DepositFormValues>,
    mode: "onSubmit", // Validate only on submit - works correctly with default values
    defaultValues: {
      accountId: initialAccountId,
      activityDate: new Date(),
      amount: undefined,
      comment: null,
      fxRate: undefined,
      ...defaultValues,
      currency: defaultValues?.currency?.trim() || initialCurrency,
    },
  });

  useActivityCurrency(form, accounts, { isEditing });

  const { watch } = form;
  const accountId = watch("accountId");
  const currency = watch("currency");

  // Get account currency from selected account
  const selectedAccount = useMemo(
    () => accounts.find((a) => a.value === accountId),
    [accounts, accountId],
  );
  const accountCurrency = selectedAccount?.currency;
  const pfKind = isProvidentFundAccountType(selectedAccount?.accountType)
    ? selectedAccount?.accountType
    : undefined;
  const moneyDecimals = cryptoMoneyDecimals(selectedAccount?.accountType);

  const handleSubmit = createValidatedSubmit(form, async (data) => {
    // Other accounts keep whatever subtype the deposit already had.
    const subtype = pfKind
      ? fromShareValue(data.subtype, pfKind)
      : data.subtype && data.subtype !== NO_SUBTYPE
        ? data.subtype
        : null;
    await onSubmit({ ...data, subtype });
  });

  return (
    <FormProvider {...form}>
      <form onSubmit={handleSubmit} className="space-y-4">
        <FormSection title={t("activity:form.section_account")}>
          <AccountSelect name="accountId" accounts={accounts} />
          <DatePicker name="activityDate" label={t("activity:field_date")} />
        </FormSection>

        <FormSection title={t("activity:form.section_amount")}>
          <AmountInput
            name="amount"
            label={t("activity:form.label_amount")}
            currency={currency}
            maxDecimalPlaces={moneyDecimals}
          />
          {pfKind && <ProvidentFundShareSelect kind={pfKind} />}
        </FormSection>

        {/* Advanced options (currency, FX rate) and notes, collapsed by default */}
        <AdvancedOptionsSection
          title={t("activity:form.section_advanced_notes")}
          dashed
          currencyName="currency"
          fxRateName="fxRate"
          accountCurrency={accountCurrency}
          baseCurrency={baseCurrency}
          showSubtype={false}
        >
          <NotesInput
            name="comment"
            label={t("activity:form.label_notes")}
            placeholder={t("activity:form.placeholder_note")}
          />
        </AdvancedOptionsSection>

        {/* Action Buttons */}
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
            {isEditing ? t("activity:form.button_update") : t("activity:form.button_add_deposit")}
          </Button>
        </div>
      </form>
    </FormProvider>
  );
}

// Radix Select can't hold an empty value, so "no subtype" has a name here.
const NO_SUBTYPE = "NONE";

const EPF_SHARES = [
  PF.EPF_EMPLOYEE,
  PF.EPF_VPF,
  PF.EPF_EMPLOYER,
  PF.PF_OPENING_BALANCE,
  NO_SUBTYPE,
];
const PPF_SHARES = [NO_SUBTYPE, PF.PF_OPENING_BALANCE];

/** The stored subtype for the picked share; a new EPF deposit is your share. */
export function fromShareValue(value: string | null | undefined, kind: string): string | null {
  const shares = kind === AccountType.EPF ? EPF_SHARES : PPF_SHARES;
  if (!value || !shares.includes(value)) {
    return kind === AccountType.EPF && !value ? PF.EPF_EMPLOYEE : null;
  }
  return value === NO_SUBTYPE ? null : value;
}

function ProvidentFundShareSelect({ kind }: { kind: string }) {
  const { t } = useTranslation(["activity"]);
  const shares = kind === AccountType.EPF ? EPF_SHARES : PPF_SHARES;
  const label = (value: string) => {
    switch (value) {
      case PF.EPF_EMPLOYEE:
        return t("activity:form.pf_share_employee");
      case PF.EPF_VPF:
        return t("activity:form.pf_share_vpf");
      case PF.EPF_EMPLOYER:
        return t("activity:form.pf_share_employer");
      case PF.PF_OPENING_BALANCE:
        return t("activity:form.pf_share_opening");
      default:
        return kind === AccountType.EPF
          ? t("activity:form.pf_share_unknown")
          : t("activity:form.pf_share_deposit");
    }
  };
  return (
    <FormField
      name="subtype"
      render={({ field }) => {
        const current = (field.value as string | null | undefined) ?? "";
        const value = shares.includes(current)
          ? current
          : kind === AccountType.EPF && !current
            ? PF.EPF_EMPLOYEE
            : NO_SUBTYPE;
        return (
          <FormItem>
            <FormLabel>{t("activity:form.pf_share_label")}</FormLabel>
            <Select value={value} onValueChange={field.onChange}>
              <FormControl>
                <SelectTrigger aria-label={t("activity:form.pf_share_label")}>
                  {/* The label, not the stored code, before the list first opens. */}
                  <SelectValue>{label(value)}</SelectValue>
                </SelectTrigger>
              </FormControl>
              <SelectContent>
                {shares.map((share) => (
                  <SelectItem key={share} value={share}>
                    {label(share)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <FormMessage />
          </FormItem>
        );
      }}
    />
  );
}
