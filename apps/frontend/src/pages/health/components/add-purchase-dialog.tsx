import { useActivityMutations } from "@/pages/activity/hooks/use-activity-mutations";
import { useAccounts } from "@/hooks/use-accounts";
import { ActivityType } from "@/lib/constants";
import type { ActivityCreate, HealthIssue, MissingPurchasePayload } from "@/lib/types";
import { Spinner } from "@wealthfolio/ui";
import { Button } from "@wealthfolio/ui/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@wealthfolio/ui/components/ui/dialog";
import { Input } from "@wealthfolio/ui/components/ui/input";
import { Label } from "@wealthfolio/ui/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@wealthfolio/ui/components/ui/radio-group";
import { useState } from "react";

/** Health issue code of a sale with no purchase behind it. */
export const MISSING_PURCHASE_CODE = "missing_purchase";
/** Fix action that opens this form instead of running on the backend. */
export const ADD_MISSING_PURCHASE_ACTION = "add_missing_purchase";

export function isMissingPurchase(issue: HealthIssue): boolean {
  return issue.code === MISSING_PURCHASE_CODE;
}

export function missingPurchasePayload(issue: HealthIssue | null): MissingPurchasePayload | null {
  if (!issue || issue.fixAction?.id !== ADD_MISSING_PURCHASE_ACTION) return null;
  return issue.fixAction.payload as MissingPurchasePayload;
}

/** How the shares came into the account. */
export type PurchaseSource = "market" | "outside";

export interface PurchaseFormValues {
  source: PurchaseSource;
  quantity: string;
  /** Per share: the price paid, or for ESOP shares the market value on allotment. */
  price: string;
  fee: string;
  /** YYYY-MM-DD */
  date: string;
}

const positive = (value: string) => {
  const n = Number(value);
  return Number.isFinite(n) && n > 0;
};

/** What is wrong with the form, or null when it can be saved. */
export function purchaseFormError(values: PurchaseFormValues, saleDate: string): string | null {
  if (!positive(values.quantity)) return "Enter how many shares.";
  if (!positive(values.price)) return "Enter the price per share.";
  if (values.fee && !(Number(values.fee) >= 0)) return "Charges can't be negative.";
  if (!/^\d{4}-\d{2}-\d{2}$/.test(values.date)) return "Enter the date.";
  if (values.date > saleDate) return `The purchase must be on or before the sale (${saleDate}).`;
  return null;
}

/**
 * A note when the purchase is dated on the sale day: the tax page counts a
 * share bought and sold on one day as an intraday trade (speculative
 * business income), not a capital gain.
 */
export function purchaseFormWarning(values: PurchaseFormValues, saleDate: string): string | null {
  if (values.date !== saleDate) return null;
  return values.source === "outside"
    ? "Shares allotted and sold on the same day are a short-term capital gain, but the tax page counts any shares that arrive and are sold on one day as an intraday trade. If the allotment was on an earlier day, use that date."
    : "A purchase on the sale day makes this an intraday trade, which is taxed as business income, not as a capital gain. Use the real purchase date if it was earlier.";
}

/**
 * The rows that record the missing shares. Bought on the market: a purchase,
 * plus the money that paid for it, so the account's cash doesn't go below
 * zero. From outside (ESOP allotment, gift, inheritance): the shares arrive
 * at their cost, with no money moving.
 */
export function purchaseActivities(
  values: PurchaseFormValues,
  payload: Pick<MissingPurchasePayload, "accountId" | "assetId">,
  currency: string | undefined,
): ActivityCreate[] {
  const base = {
    accountId: payload.accountId,
    activityDate: values.date,
    asset: { id: payload.assetId },
    quantity: values.quantity,
    unitPrice: values.price,
    currency,
  };
  if (values.source === "outside") {
    return [
      {
        ...base,
        activityType: ActivityType.TRANSFER_IN,
        comment: "Shares added from outside (ESOP allotment, gift or inheritance)",
        metadata: { flow: { is_external: true } },
      },
    ];
  }
  const fee = values.fee ? Number(values.fee) : 0;
  const paid = Number(values.quantity) * Number(values.price) + fee;
  return [
    {
      ...base,
      activityType: ActivityType.BUY,
      fee: values.fee || undefined,
      comment: "Missing purchase, added from the Health check",
    },
    {
      accountId: payload.accountId,
      activityType: ActivityType.DEPOSIT,
      activityDate: values.date,
      amount: paid.toFixed(2),
      currency,
      comment: "Money in for the added purchase",
    },
  ];
}

/** "Add the purchase": a prefilled form; nothing is added until Save. */
export function AddPurchaseDialog({
  issue,
  onOpenChange,
}: {
  issue: HealthIssue | null;
  onOpenChange: (open: boolean) => void;
}) {
  const payload = missingPurchasePayload(issue);
  const { accounts } = useAccounts({ filterActive: false, includeArchived: true });
  const { saveActivitiesMutation } = useActivityMutations();
  const [values, setValues] = useState<PurchaseFormValues>({
    source: "market",
    quantity: "",
    price: "",
    fee: "",
    date: "",
  });
  // Prefill when another flag is opened (adjusting state during render).
  const [formFor, setFormFor] = useState<string | null>(null);
  if (!payload && formFor !== null) setFormFor(null);
  if (payload && issue && issue.id !== formFor) {
    setFormFor(issue.id);
    setValues({
      source: "market",
      quantity: payload.quantity,
      price: "",
      fee: "",
      date: payload.date,
    });
  }

  const set = (patch: Partial<PurchaseFormValues>) => setValues((v) => ({ ...v, ...patch }));
  const error = payload ? purchaseFormError(values, payload.saleDate) : null;
  const warning = payload && !error ? purchaseFormWarning(values, payload.saleDate) : null;
  const account = accounts.find((a) => a.id === payload?.accountId);

  const save = () => {
    if (!payload || error) return;
    saveActivitiesMutation.mutate(
      { creates: purchaseActivities(values, payload, account?.currency) },
      {
        onSuccess: (result) => {
          if (!result.errors?.length) onOpenChange(false);
        },
      },
    );
  };

  return (
    <Dialog open={payload !== null} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md" data-testid="add-purchase-dialog">
        <DialogHeader>
          <DialogTitle>
            Add the purchase: {payload?.assetLabel} in {account?.name ?? "this account"}
          </DialogTitle>
          <DialogDescription>
            The sale on {payload?.saleDate} sold {payload?.saleQuantity} shares, {payload?.quantity}{" "}
            of them with no purchase. Enter how they came into the account, so the sale has a cost
            and a purchase date for tax.
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <RadioGroup
            value={values.source}
            onValueChange={(v) => set({ source: v as PurchaseSource })}
            className="space-y-1"
          >
            <label className="flex items-center gap-2 text-sm">
              <RadioGroupItem value="market" id="purchase-market" />
              Bought on the stock market
            </label>
            <label className="flex items-center gap-2 text-sm">
              <RadioGroupItem value="outside" id="purchase-outside" />
              ESOP or RSU allotment, gift or inheritance
            </label>
          </RadioGroup>
          {values.source === "outside" && (
            <p className="text-muted-foreground text-xs">
              For ESOP or RSU shares, the cost for tax is the market value on the allotment date
              (the value your employer taxed as salary, shown on your payslip or Form 16). Enter
              that value per share and the allotment date. For a gift or inheritance, enter the
              original owner's cost and purchase date.
            </p>
          )}
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label htmlFor="purchase-quantity">Shares</Label>
              <Input
                id="purchase-quantity"
                inputMode="decimal"
                value={values.quantity}
                onChange={(e) => set({ quantity: e.target.value.trim() })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="purchase-date">
                {values.source === "outside" ? "Allotment or purchase date" : "Purchase date"}
              </Label>
              <Input
                id="purchase-date"
                type="date"
                value={values.date}
                onChange={(e) => set({ date: e.target.value })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="purchase-price">
                {values.source === "outside" ? "Cost per share" : "Price per share"}
              </Label>
              <Input
                id="purchase-price"
                inputMode="decimal"
                value={values.price}
                onChange={(e) => set({ price: e.target.value.trim() })}
              />
            </div>
            {values.source === "market" && (
              <div className="space-y-1.5">
                <Label htmlFor="purchase-fee">Charges (optional)</Label>
                <Input
                  id="purchase-fee"
                  inputMode="decimal"
                  value={values.fee}
                  onChange={(e) => set({ fee: e.target.value.trim() })}
                />
              </div>
            )}
          </div>
          <p className="text-muted-foreground text-xs">
            The date is set to the day before the sale. Change it to the real date: it decides
            whether the gain is short- or long-term.
            {values.source === "market" &&
              " The money that paid for it is added as money in, so the account's cash stays right."}
          </p>
          {error && <p className="text-destructive text-xs">{error}</p>}
          {warning && (
            <p className="text-warning text-xs" data-testid="add-purchase-warning">
              {warning}
            </p>
          )}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            onClick={save}
            disabled={!!error || !account || saveActivitiesMutation.isPending}
            data-testid="save-purchase"
          >
            {saveActivitiesMutation.isPending && <Spinner className="me-2 h-4 w-4" />}
            Save purchase
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
