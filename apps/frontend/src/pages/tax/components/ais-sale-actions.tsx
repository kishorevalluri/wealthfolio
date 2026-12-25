import TickerSearchInput from "@/components/ticker-search";
import { searchActivities } from "@/adapters";
import { useAccounts } from "@/hooks/use-accounts";
import { ActivityType } from "@/lib/constants";
import type {
  ActivityCreate,
  ActivityDetails,
  ActivityUpdate,
  AssetResolutionInput,
  HealthIssue,
  MarkOwnTransferPayload,
  MissingPurchasePayload,
  SymbolSearchResult,
} from "@/lib/types";
import { useActivityMutations } from "@/pages/activity/hooks/use-activity-mutations";
import {
  isMissingPurchase,
  missingPurchasePayload,
} from "@/pages/health/components/add-purchase-dialog";
import {
  isPossibleOwnTransfer,
  markTransferPayload,
} from "@/pages/health/components/mark-transfer-dialog";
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
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { nameScore, type SaleAction, type SaleFigures, type SaleFlag } from "../ais/ais-reconcile";

/** The Health flags the AIS check can point a sale row to. */
export function saleFlagsFromIssues(issues: HealthIssue[]): SaleFlag[] {
  const flags: SaleFlag[] = [];
  for (const issue of issues) {
    if (isMissingPurchase(issue)) {
      const p: MissingPurchasePayload | null = missingPurchasePayload(issue);
      if (p)
        flags.push({
          kind: "missing-purchase",
          issueId: issue.id,
          assetId: p.assetId,
          isin: p.isin ?? undefined,
          saleDate: p.saleDate,
        });
    } else if (isPossibleOwnTransfer(issue)) {
      const p: MarkOwnTransferPayload | null = markTransferPayload(issue);
      if (p?.kind === "sale" && p.saleDate)
        flags.push({
          kind: "transfer",
          issueId: issue.id,
          assetId: p.assetId,
          isin: p.isin ?? undefined,
          saleDate: p.saleDate,
        });
    }
  }
  return flags;
}

const fmtQty = (n: number) => n.toLocaleString("en-IN", { maximumFractionDigits: 4 });
const fmtPrice = (n: number) =>
  `₹${n.toLocaleString("en-IN", { minimumFractionDigits: 2, maximumFractionDigits: 4 })}`;
const fmtValue = (f: SaleFigures) =>
  `₹${(f.quantity * f.unitPrice).toLocaleString("en-IN", { maximumFractionDigits: 2 })}`;

/**
 * The edit "Use AIS values" makes: the sell keeps its account, date, share,
 * charges and note; only the quantity and price change.
 */
export function aisValuesUpdate(activity: ActivityDetails, after: SaleFigures): ActivityUpdate {
  return {
    id: activity.id,
    accountId: activity.accountId,
    activityType: activity.activityType,
    subtype: activity.subtype ?? undefined,
    activityDate: new Date(activity.date).toISOString(),
    currency: activity.currency,
    quantity: String(after.quantity),
    unitPrice: String(after.unitPrice),
  };
}

type Action<K extends SaleAction["kind"]> = Extract<SaleAction, { kind: K }>;

/** "Use AIS values": before and after, and nothing changes until Save. */
export function UseAisValuesDialog({
  action,
  name,
  onOpenChange,
}: {
  action: Action<"use-ais"> | null;
  name: string;
  onOpenChange: (open: boolean) => void;
}) {
  const { saveActivitiesMutation } = useActivityMutations();
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const save = async () => {
    if (!action) return;
    setError(null);
    setLoading(true);
    try {
      const found = await searchActivities(0, 1, { activityIds: [action.activityId] }, "");
      const activity = found.data[0];
      if (!activity) throw new Error("The sale is no longer in the app.");
      saveActivitiesMutation.mutate(
        { updates: [aisValuesUpdate(activity, action.after)] },
        {
          onSuccess: (result) => {
            if (!result.errors?.length) onOpenChange(false);
          },
        },
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not load the sale.");
    } finally {
      setLoading(false);
    }
  };

  const row = (label: string, before: string, after: string) => (
    <tr className={before !== after ? "font-medium" : "text-muted-foreground"}>
      <td className="py-1 pr-4">{label}</td>
      <td className="py-1 pr-4 text-end">{before}</td>
      <td className="py-1 text-end">{after}</td>
    </tr>
  );

  return (
    <Dialog open={action !== null} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md" data-testid="use-ais-dialog">
        <DialogHeader>
          <DialogTitle>Use AIS values: {name}</DialogTitle>
          <DialogDescription>
            Changes this sale in the app to what AIS reports. Only do this if AIS is right, for
            example when the contract note shows AIS's figures. The sale date and charges stay as
            they are; the cash from the sale moves by the change in sale value, and the matched
            purchases are worked out again.
          </DialogDescription>
        </DialogHeader>
        {action && (
          <table className="w-full text-sm">
            <thead>
              <tr className="text-muted-foreground text-xs">
                <th className="pb-1 text-start font-normal" />
                <th className="pr-4 pb-1 text-end font-normal">Now</th>
                <th className="pb-1 text-end font-normal">After</th>
              </tr>
            </thead>
            <tbody>
              {row("Shares", fmtQty(action.before.quantity), fmtQty(action.after.quantity))}
              {row(
                "Price per share",
                fmtPrice(action.before.unitPrice),
                fmtPrice(action.after.unitPrice),
              )}
              {row("Sale value", fmtValue(action.before), fmtValue(action.after))}
            </tbody>
          </table>
        )}
        {error && <p className="text-destructive text-sm">{error}</p>}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Keep the app's figures
          </Button>
          <Button
            onClick={() => void save()}
            disabled={loading || saveActivitiesMutation.isPending}
            data-testid="use-ais-save"
          >
            {(loading || saveActivitiesMutation.isPending) && <Spinner className="mr-2" />}
            Use AIS values
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export interface AddSaleFormValues {
  accountId: string;
  quantity: string;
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
export function addSaleFormError(
  values: AddSaleFormValues,
  asset: AssetResolutionInput | null,
): string | null {
  if (!values.accountId) return "Choose the account the shares were sold from.";
  if (!asset) return "Choose the share.";
  if (!positive(values.quantity)) return "Enter how many shares.";
  if (!positive(values.price)) return "Enter the price per share.";
  if (values.fee && !(Number(values.fee) >= 0)) return "Charges can't be negative.";
  if (!/^\d{4}-\d{2}-\d{2}$/.test(values.date)) return "Enter the date.";
  return null;
}

/**
 * The rows that record the sale: the sell, and the money taken out of the
 * account after it, as statement imports do, so the account's cash stays put.
 */
export function addSaleActivities(
  values: AddSaleFormValues,
  asset: AssetResolutionInput,
  currency: string | undefined,
): ActivityCreate[] {
  const fee = values.fee ? Number(values.fee) : 0;
  const received = Number(values.quantity) * Number(values.price) - fee;
  return [
    {
      accountId: values.accountId,
      activityType: ActivityType.SELL,
      activityDate: values.date,
      asset,
      quantity: values.quantity,
      unitPrice: values.price,
      fee: values.fee || undefined,
      currency,
      comment: "Sale added from the AIS check",
    },
    {
      accountId: values.accountId,
      activityType: ActivityType.WITHDRAWAL,
      activityDate: values.date,
      amount: Math.max(received, 0).toFixed(2),
      currency,
      comment: "Money out for the added sale",
    },
  ];
}

const shiftDays = (day: string, days: number) => {
  const d = new Date(`${day}T00:00:00Z`);
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
};

/**
 * Sells already in the app that may be the sale AIS lists: same share (by id,
 * or by a close name when the app's share isn't known), from a week before
 * the AIS date to the day after.
 */
export function possiblySameSales(
  activities: ActivityDetails[],
  action: Pick<Action<"add-sale">, "assetId" | "name">,
): ActivityDetails[] {
  return activities.filter((a) =>
    action.assetId
      ? a.assetId === action.assetId
      : nameScore(action.name, a.assetName || a.assetSymbol || "") >= 0.6,
  );
}

/** The asset a picked search result resolves to, as the activity form does it. */
export function assetFromSearch(
  symbol: string,
  result: SymbolSearchResult | undefined,
): AssetResolutionInput {
  return {
    symbol: (result?.canonicalSymbol || symbol).trim().toUpperCase(),
    exchangeMic: result?.canonicalExchangeMic || result?.exchangeMic || undefined,
    name: result?.longName || result?.shortName || undefined,
    quoteCcy: result?.currency || undefined,
    providerId: result?.providerId || undefined,
    providerSymbol: result?.providerSymbol || undefined,
  };
}

/** "Add this sale": prefilled from AIS; nothing is added until Save. */
export function AddAisSaleDialog({
  action,
  onOpenChange,
}: {
  action: Action<"add-sale"> | null;
  onOpenChange: (open: boolean) => void;
}) {
  const { accounts: all } = useAccounts({ filterActive: true, includeArchived: false });
  const accounts = all.filter((a) => a.trackingMode !== "HOLDINGS");
  const { saveActivitiesMutation } = useActivityMutations();
  const [values, setValues] = useState<AddSaleFormValues>({
    accountId: "",
    quantity: "",
    price: "",
    fee: "",
    date: "",
  });
  const [picked, setPicked] = useState<AssetResolutionInput | null>(null);
  const [pickedLabel, setPickedLabel] = useState<string | undefined>(undefined);

  // Prefill when another row is opened (adjusting state during render).
  const key = action ? `${action.isin ?? action.name}|${action.date}` : null;
  const [formFor, setFormFor] = useState<string | null>(null);
  if (key !== formFor) {
    setFormFor(key);
    setPicked(null);
    setPickedLabel(undefined);
    if (action) {
      setValues({
        accountId: accounts.length === 1 ? accounts[0].id : "",
        quantity: String(action.figures.quantity),
        price: String(action.figures.unitPrice),
        fee: "",
        date: action.date,
      });
    }
  }

  const asset: AssetResolutionInput | null = action?.assetId ? { id: action.assetId } : picked;
  // A sale the app already has (left out of the gains, so not on the AIS
  // card) must not be added twice: show any sell of the share near the date.
  const { data: nearby = [] } = useQuery({
    queryKey: ["ais-add-sale-nearby", action],
    enabled: !!action,
    queryFn: async () => {
      if (!action) return [];
      const found = await searchActivities(
        0,
        250,
        {
          activityTypes: [ActivityType.SELL],
          dateFrom: shiftDays(action.date, -7),
          dateTo: shiftDays(action.date, 1),
        },
        "",
      );
      return possiblySameSales(found.data, action);
    },
  });
  const error = action ? addSaleFormError(values, asset) : null;
  const set = (patch: Partial<AddSaleFormValues>) => setValues((v) => ({ ...v, ...patch }));
  const account = accounts.find((a) => a.id === values.accountId);

  const save = () => {
    if (!action || error || !asset) return;
    saveActivitiesMutation.mutate(
      { creates: addSaleActivities(values, asset, account?.currency) },
      {
        onSuccess: (result) => {
          if (!result.errors?.length) onOpenChange(false);
        },
      },
    );
  };

  return (
    <Dialog open={action !== null} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md" data-testid="add-ais-sale-dialog">
        <DialogHeader>
          <DialogTitle>Add this sale: {action?.name}</DialogTitle>
          <DialogDescription>
            AIS reports this sale and the app doesn't have it. Check the figures against your
            contract note and change anything that is not right. If the app has no purchase for
            these shares, it will ask for one after you save.
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <div className="space-y-1.5">
            <Label htmlFor="ais-sale-account">Sold from</Label>
            <Select
              value={values.accountId}
              onValueChange={(v) => set({ accountId: String(v ?? "") })}
            >
              <SelectTrigger id="ais-sale-account" data-testid="ais-sale-account">
                <SelectValue placeholder="Choose an account">{account?.name}</SelectValue>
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
          {!action?.assetId && (
            <div className="space-y-1.5">
              <Label>Share</Label>
              <TickerSearchInput
                aria-label="Share"
                value={pickedLabel}
                defaultCurrency={account?.currency}
                onSelectResult={(symbol, result) => {
                  setPicked(assetFromSearch(symbol, result));
                  setPickedLabel(symbol);
                }}
                onClear={() => {
                  setPicked(null);
                  setPickedLabel(undefined);
                }}
              />
              <p className="text-muted-foreground text-xs">
                Search by name{action?.isin ? ` or ISIN (${action.isin})` : ""}.
              </p>
            </div>
          )}
          <div className="grid grid-cols-2 gap-3">
            <div className="space-y-1.5">
              <Label htmlFor="ais-sale-quantity">Shares</Label>
              <Input
                id="ais-sale-quantity"
                inputMode="decimal"
                value={values.quantity}
                onChange={(e) => set({ quantity: e.target.value })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="ais-sale-price">Price per share (₹)</Label>
              <Input
                id="ais-sale-price"
                inputMode="decimal"
                value={values.price}
                onChange={(e) => set({ price: e.target.value })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="ais-sale-fee">Charges (₹, optional)</Label>
              <Input
                id="ais-sale-fee"
                inputMode="decimal"
                value={values.fee}
                onChange={(e) => set({ fee: e.target.value })}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="ais-sale-date">Sale date</Label>
              <Input
                id="ais-sale-date"
                type="date"
                value={values.date}
                onChange={(e) => set({ date: e.target.value })}
              />
            </div>
          </div>
          {nearby.length > 0 && (
            <div className="text-warning space-y-1 text-sm" data-testid="ais-sale-nearby">
              <p>
                The app already has {nearby.length === 1 ? "a sale" : `${nearby.length} sales`} of
                this share near this date. If it is the same sale, don't add it again: fix the
                existing sale (or add its purchase) instead.
              </p>
              {nearby.map((a) => (
                <p key={a.id} className="text-muted-foreground text-xs">
                  {new Date(a.date).toISOString().slice(0, 10)}: {a.quantity} shares in{" "}
                  {a.accountName}
                </p>
              ))}
            </div>
          )}
          <p className="text-muted-foreground text-xs">
            AIS usually gives the settlement date, one working day after the trade. Use the trade
            date from the contract note if you have it.
          </p>
          {error && <p className="text-destructive text-sm">{error}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            onClick={save}
            disabled={!!error || !account || saveActivitiesMutation.isPending}
            data-testid="add-ais-sale-save"
          >
            {saveActivitiesMutation.isPending && <Spinner className="mr-2" />}
            {nearby.length > 0 ? "Add it anyway" : "Add the sale"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
