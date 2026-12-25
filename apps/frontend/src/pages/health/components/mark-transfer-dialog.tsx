import { useActivityMutations } from "@/pages/activity/hooks/use-activity-mutations";
import { useAccounts } from "@/hooks/use-accounts";
import { ActivityType } from "@/lib/constants";
import { generateId } from "@/lib/id";
import type { ActivityCreate, HealthIssue, MarkOwnTransferPayload } from "@/lib/types";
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@wealthfolio/ui/components/ui/select";
import { useState } from "react";

/** Health issue code of a possible move between the user's own accounts. */
export const POSSIBLE_OWN_TRANSFER_CODE = "possible_own_transfer";
/** Fix action that opens this form instead of running on the backend. */
export const MARK_OWN_TRANSFER_ACTION = "mark_own_transfer";

export function isPossibleOwnTransfer(issue: HealthIssue): boolean {
  return issue.code === POSSIBLE_OWN_TRANSFER_CODE;
}

export function markTransferPayload(issue: HealthIssue | null): MarkOwnTransferPayload | null {
  if (!issue || issue.fixAction?.id !== MARK_OWN_TRANSFER_ACTION) return null;
  return issue.fixAction.payload as MarkOwnTransferPayload;
}

export interface TransferFormValues {
  fromAccountId: string;
  toAccountId: string;
  quantity: string;
  /** YYYY-MM-DD */
  date: string;
}

/**
 * What is wrong with the form, or null when it can be saved. For a sale flag
 * the move must come before the sale, or the sale still finds nothing.
 */
export function transferFormError(
  values: TransferFormValues,
  saleDate?: string | null,
): string | null {
  if (!values.fromAccountId) return "Choose the account the shares left.";
  if (!values.toAccountId) return "Choose the account the shares arrived in.";
  if (values.fromAccountId === values.toAccountId) return "Choose two different accounts.";
  const quantity = Number(values.quantity);
  if (!Number.isFinite(quantity) || quantity <= 0) return "Enter how many shares moved.";
  if (!/^\d{4}-\d{2}-\d{2}$/.test(values.date)) return "Enter the date of the move.";
  if (saleDate && values.date >= saleDate)
    return `The move must be before the sale on ${saleDate}.`;
  return null;
}

/**
 * The two rows a move between own accounts is recorded as: a transfer out of
 * one account and a transfer in to the other, linked by one group id. The
 * linked pair carries the shares' lots across with their purchase dates and
 * cost, so a later sale is taxed from the original purchase.
 */
export function transferActivities(
  values: TransferFormValues,
  payload: Pick<MarkOwnTransferPayload, "assetId" | "unitCost">,
  currencyOf: (accountId: string) => string | undefined,
  sourceGroupId: string = generateId("wf-own-transfer"),
): ActivityCreate[] {
  const base = {
    activityDate: values.date,
    asset: { id: payload.assetId },
    quantity: values.quantity,
    // Used only for units the source account turns out not to hold.
    unitPrice: payload.unitCost ?? "0",
    sourceGroupId,
    comment: "Moved between my accounts (off-market transfer)",
    // Marks the pair as an internal transfer, so editing or deleting one leg
    // on the Activities page changes both and the lots stay carried.
    metadata: {
      flow: { is_external: false },
      transfer: { source: "wealthfolio", kind: "internal_securities" },
    },
  };
  return [
    {
      ...base,
      accountId: values.fromAccountId,
      activityType: ActivityType.TRANSFER_OUT,
      currency: currencyOf(values.fromAccountId),
    },
    {
      ...base,
      accountId: values.toAccountId,
      activityType: ActivityType.TRANSFER_IN,
      currency: currencyOf(values.toAccountId),
    },
  ];
}

/**
 * "Mark as transfer": a form prefilled from the flag, every field editable.
 * Nothing is recorded until the user saves it.
 */
export function MarkTransferDialog({
  issue,
  onOpenChange,
}: {
  issue: HealthIssue | null;
  onOpenChange: (open: boolean) => void;
}) {
  const payload = markTransferPayload(issue);
  const { accounts } = useAccounts({ filterActive: true, includeArchived: false });
  const { saveActivitiesMutation } = useActivityMutations();
  const [values, setValues] = useState<TransferFormValues>({
    fromAccountId: "",
    toAccountId: "",
    quantity: "",
    date: "",
  });

  // Prefill when another flag is opened (adjusting state during render).
  const [formFor, setFormFor] = useState<string | null>(null);
  if (!payload && formFor !== null) setFormFor(null);
  if (payload && issue && issue.id !== formFor) {
    setFormFor(issue.id);
    setValues({
      fromAccountId: payload.fromAccountId ?? "",
      toAccountId: payload.toAccountId ?? "",
      quantity: payload.quantity,
      date: payload.date,
    });
  }

  const error = transferFormError(values, payload?.kind === "sale" ? payload.saleDate : null);
  const set = (patch: Partial<TransferFormValues>) => setValues((v) => ({ ...v, ...patch }));

  const save = () => {
    if (!payload || error) return;
    const creates = transferActivities(
      values,
      payload,
      (id) => accounts.find((a) => a.id === id)?.currency,
    );
    saveActivitiesMutation.mutate(
      { creates },
      {
        onSuccess: (result) => {
          if (!result.errors?.length) onOpenChange(false);
        },
      },
    );
  };

  const accountSelect = (
    id: string,
    label: string,
    value: string,
    onChange: (v: string) => void,
  ) => (
    <div className="space-y-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Select value={value} onValueChange={(v) => onChange(String(v ?? ""))}>
        <SelectTrigger id={id} data-testid={id}>
          <SelectValue placeholder="Choose an account">
            {accounts.find((a) => a.id === value)?.name}
          </SelectValue>
        </SelectTrigger>
        <SelectContent>
          {accounts.map((a) => (
            <SelectItem key={a.id} value={a.id}>
              {a.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );

  return (
    <Dialog open={payload !== null} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md" data-testid="mark-transfer-dialog">
        <DialogHeader>
          <DialogTitle>Mark as transfer: {payload?.assetLabel}</DialogTitle>
          <DialogDescription>
            Records the shares moving between your own accounts. They keep their purchase date and
            cost, so a later sale is taxed from the original purchase. Check the details and change
            anything that is not right.
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          {accountSelect("transfer-from", "From account", values.fromAccountId, (v) =>
            set({ fromAccountId: v }),
          )}
          {accountSelect("transfer-to", "To account", values.toAccountId, (v) =>
            set({ toAccountId: v }),
          )}
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label htmlFor="transfer-quantity">Shares</Label>
              <Input
                id="transfer-quantity"
                inputMode="decimal"
                value={values.quantity}
                onChange={(e) => set({ quantity: e.target.value.trim() })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="transfer-date">Date of the move</Label>
              <Input
                id="transfer-date"
                type="date"
                value={values.date}
                onChange={(e) => set({ date: e.target.value })}
              />
            </div>
          </div>
          {payload?.kind === "sale" && (
            <p className="text-muted-foreground text-xs">
              The date is set to the day before the sale. If you know the real date of the move,
              enter it; it must be before the sale.
            </p>
          )}
          {payload?.kind === "statement" && values.date > payload.date && (
            <p className="text-warning text-xs">
              This date is after the statement date ({payload.date}), so the statement will still
              not match.
            </p>
          )}
          {error && <p className="text-destructive text-xs">{error}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            onClick={save}
            disabled={!!error || saveActivitiesMutation.isPending}
            data-testid="save-transfer"
          >
            {saveActivitiesMutation.isPending && <Spinner className="me-2 h-4 w-4" />}
            Save transfer
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
