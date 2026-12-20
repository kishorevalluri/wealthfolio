import { useTranslation } from "react-i18next";
import { Input } from "@wealthfolio/ui/components/ui/input";
import { Label } from "@wealthfolio/ui/components/ui/label";
import { Switch } from "@wealthfolio/ui/components/ui/switch";
import { DatePickerInput, ResponsiveSelect } from "@wealthfolio/ui";
import { FD_COMPOUNDING, FD_PAYOUT, type FdCompounding, type FdPayout } from "../lib/fixed-deposit";

export interface FixedDepositFieldValues {
  isFixedDeposit?: boolean;
  fdRate?: string;
  fdMaturityDate?: Date;
  fdCompounding?: FdCompounding;
  fdPayout?: FdPayout;
}

interface FixedDepositFieldsProps {
  /** The switch goes above the amount and start date, the terms below them. */
  part: "switch" | "terms";
  values: FixedDepositFieldValues;
  onChange: (field: keyof FixedDepositFieldValues, value: string | boolean | Date) => void;
}

/** The fixed deposit switch and terms shown for assets of kind Other. */
export function FixedDepositFields({ part, values, onChange }: FixedDepositFieldsProps) {
  const { t } = useTranslation();
  if (part === "switch") {
    return (
      <div className="flex items-center justify-between gap-4">
        <div>
          <Label htmlFor="fd-switch" className="text-foreground text-sm font-medium">
            {t("asset:fixedDeposit.toggle")}
          </Label>
          <p className="text-muted-foreground text-xs">{t("asset:fixedDeposit.toggle_hint")}</p>
        </div>
        <Switch
          id="fd-switch"
          checked={!!values.isFixedDeposit}
          onCheckedChange={(checked) => onChange("isFixedDeposit", checked)}
        />
      </div>
    );
  }
  if (!values.isFixedDeposit) return null;
  return (
    <div className="space-y-4">
      <>
        <div className="grid gap-4 sm:grid-cols-2">
          <div className="space-y-2">
            <Label htmlFor="fd-rate" className="text-foreground text-sm font-medium">
              {t("asset:fixedDeposit.rate")}
            </Label>
            <Input
              id="fd-rate"
              inputMode="decimal"
              value={values.fdRate ?? ""}
              onChange={(e) => onChange("fdRate", e.target.value)}
              placeholder="7.10"
              className="h-11"
            />
          </div>
          <div className="space-y-2">
            <Label className="text-foreground text-sm font-medium">
              {t("asset:fixedDeposit.maturity_date")}
            </Label>
            <DatePickerInput
              aria-label={t("asset:fixedDeposit.maturity_date")}
              value={values.fdMaturityDate}
              onChange={(date) => date && onChange("fdMaturityDate", date)}
            />
          </div>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <div className="space-y-2">
            <Label className="text-foreground text-sm font-medium">
              {t("asset:fixedDeposit.compounding")}
            </Label>
            <ResponsiveSelect
              aria-label={t("asset:fixedDeposit.compounding")}
              value={values.fdCompounding ?? "quarterly"}
              onValueChange={(v) => onChange("fdCompounding", v)}
              options={FD_COMPOUNDING.map((value) => ({
                value,
                label: t(`asset:fixedDeposit.compounding_option.${value}`),
              }))}
              sheetTitle={t("asset:fixedDeposit.compounding")}
            />
          </div>
          <div className="space-y-2">
            <Label className="text-foreground text-sm font-medium">
              {t("asset:fixedDeposit.payout")}
            </Label>
            <ResponsiveSelect
              aria-label={t("asset:fixedDeposit.payout")}
              value={values.fdPayout ?? "cumulative"}
              onValueChange={(v) => onChange("fdPayout", v)}
              options={FD_PAYOUT.map((value) => ({
                value,
                label: t(`asset:fixedDeposit.payout_option.${value}`),
              }))}
              sheetTitle={t("asset:fixedDeposit.payout")}
            />
          </div>
        </div>
        <p className="text-muted-foreground text-xs">{t("asset:fixedDeposit.value_hint")}</p>
      </>
    </div>
  );
}
