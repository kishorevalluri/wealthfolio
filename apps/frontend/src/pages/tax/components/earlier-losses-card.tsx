import { getIndianEarlierLosses, saveIndianEarlierLosses } from "@/adapters";
import { QueryKeys } from "@/lib/query-keys";
import type {
  AccountScope,
  EarlierYearLoss,
  IndianLossCarriedForward,
  IndianTaxYearSummary,
} from "@/lib/types";
import { AmountDisplay } from "@wealthfolio/ui";
import { Badge } from "@wealthfolio/ui/components/ui/badge";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@wealthfolio/ui/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@wealthfolio/ui/components/ui/dialog";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { Input } from "@wealthfolio/ui/components/ui/input";
import { Label } from "@wealthfolio/ui/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@wealthfolio/ui/components/ui/select";
import { toast } from "@wealthfolio/ui/components/ui/use-toast";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { sectionRef } from "../indian-income-tax";

/** Years a capital loss can be carried forward (Section 74). */
export const LOSS_CARRY_YEARS = 8;

const num = (value?: string | null) => parseFloat(value ?? "") || 0;

export function fyLabel(startYear: number): string {
  return `FY ${startYear}-${String(startYear + 1).slice(2)}`;
}

/** The loss years a return for `returnFy` can still carry: its own and the seven before. */
export function lossYearsForReturn(returnFy: number): number[] {
  return Array.from({ length: LOSS_CARRY_YEARS }, (_, i) => returnFy - i);
}

interface RowDraft {
  shortTerm: string;
  longTerm: string;
}

/**
 * The return most recently filed by now: a year's return is due by 31 July
 * after it ends, so from April to July it is usually the year before last.
 */
export function defaultReturnFy(currentFy: number, today: Date = new Date()): number {
  const month = today.getMonth() + 1;
  return month >= 4 && month <= 7 ? currentFy - 2 : currentFy - 1;
}

function hasAmount(row?: RowDraft): boolean {
  return !!row && (row.shortTerm.trim() !== "" || row.longTerm.trim() !== "");
}

/** The figures to save from the form: each year with something in it, oldest first. */
export function lossesFromDraft(
  returnFy: number,
  draft: Record<number, RowDraft>,
): { losses: EarlierYearLoss[]; error?: string } {
  const years = lossYearsForReturn(returnFy);
  const outside = Object.keys(draft)
    .map(Number)
    .filter((year) => !years.includes(year) && hasAmount(draft[year]))
    .sort((a, b) => a - b);
  if (outside.length) {
    return {
      losses: [],
      error: `${outside.map(fyLabel).join(", ")} can't be carried forward after ${fyLabel(returnFy)}: clear ${outside.length > 1 ? "them" : "it"} or pick another return year`,
    };
  }
  const losses: EarlierYearLoss[] = [];
  for (const year of years.reverse()) {
    const row = draft[year];
    if (!row) continue;
    const st = row.shortTerm.trim().replace(/,/g, "");
    const lt = row.longTerm.trim().replace(/,/g, "");
    const stValue = st === "" ? 0 : Number(st);
    const ltValue = lt === "" ? 0 : Number(lt);
    if (!Number.isFinite(stValue) || !Number.isFinite(ltValue)) {
      return { losses: [], error: `${fyLabel(year)}: enter amounts as numbers` };
    }
    if (stValue < 0 || ltValue < 0) {
      return { losses: [], error: "Enter losses as positive amounts, without a minus sign" };
    }
    if (stValue === 0 && ltValue === 0) continue;
    losses.push({ lossFyStartYear: year, shortTerm: String(stValue), longTerm: String(ltValue) });
  }
  return { losses };
}

/** Tauri rejects with a string, the web adapter with an Error. */
function errorText(e: unknown): string {
  if (e instanceof Error) return e.message;
  return typeof e === "string" && e ? e : "Could not save the losses";
}

function EarlierLossesDialog({
  open,
  onOpenChange,
  filter,
  currentFy,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  filter: AccountScope;
  currentFy: number;
}) {
  const queryClient = useQueryClient();
  const {
    data: view,
    isSuccess: loaded,
    error: loadError,
  } = useQuery({
    queryKey: [QueryKeys.INDIAN_EARLIER_LOSSES, filter],
    queryFn: () => getIndianEarlierLosses(filter),
    enabled: open,
  });
  const own = view?.own ?? null;
  const [returnFy, setReturnFy] = useState<number | null>(null);
  const [draft, setDraft] = useState<Record<number, RowDraft> | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Start from what's saved for this scope, or last year's return.
  const effectiveReturnFy = returnFy ?? own?.returnFyStartYear ?? defaultReturnFy(currentFy);
  const effectiveDraft: Record<number, RowDraft> =
    draft ??
    Object.fromEntries(
      (own?.losses ?? []).map((l) => [
        l.lossFyStartYear,
        { shortTerm: String(num(l.shortTerm) || ""), longTerm: String(num(l.longTerm) || "") },
      ]),
    );

  const reset = () => {
    setReturnFy(null);
    setDraft(null);
    setError(null);
  };

  const mutation = useMutation({
    mutationFn: (losses: EarlierYearLoss[]) =>
      saveIndianEarlierLosses(filter, effectiveReturnFy, losses),
    onSuccess: (_, losses) => {
      queryClient.invalidateQueries({ queryKey: [QueryKeys.INDIAN_EARLIER_LOSSES] });
      queryClient.invalidateQueries({ queryKey: [QueryKeys.INDIAN_TAX_SUMMARY] });
      queryClient.invalidateQueries({ queryKey: [QueryKeys.INDIAN_HARVEST_PLAN] });
      toast({
        title: losses.length ? "Losses from your return saved" : "Losses from your return removed",
        variant: "success",
      });
      reset();
      onOpenChange(false);
    },
    onError: (e: unknown) => setError(errorText(e)),
  });

  const save = () => {
    const { losses, error: problem } = lossesFromDraft(effectiveReturnFy, effectiveDraft);
    if (problem) {
      setError(problem);
      return;
    }
    mutation.mutate(losses);
  };

  const setCell = (year: number, field: keyof RowDraft, value: string) => {
    const row = effectiveDraft[year] ?? { shortTerm: "", longTerm: "" };
    setDraft({ ...effectiveDraft, [year]: { ...row, [field]: value } });
  };

  const returnYears = Array.from({ length: 10 }, (_, i) => currentFy - 1 - i);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) reset();
        onOpenChange(next);
      }}
    >
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>Losses from your last return</DialogTitle>
          <DialogDescription>
            Copy the losses still left to carry forward from Schedule CFL of the last income tax
            return you filed. They are used from the next year on, in place of the losses worked out
            from the sales recorded here for those years ({sectionRef("74", currentFy)}).
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <div className="space-y-1">
            <Label htmlFor="earlier-losses-return">Return filed for</Label>
            <Select
              disabled={!loaded}
              value={String(effectiveReturnFy)}
              onValueChange={(value) => value && setReturnFy(parseInt(value))}
            >
              <SelectTrigger id="earlier-losses-return">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {returnYears.map((year) => (
                  <SelectItem key={year} value={String(year)}>
                    {fyLabel(year)} (AY {year + 1}-{String(year + 2).slice(2)})
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-2">
            <div className="text-muted-foreground grid grid-cols-3 gap-2 text-xs">
              <span>Year of loss</span>
              <span>Short-term loss left (₹)</span>
              <span>Long-term loss left (₹)</span>
            </div>
            {lossYearsForReturn(effectiveReturnFy).map((year) => (
              <div key={year} className="grid grid-cols-3 items-center gap-2">
                <span className="text-sm">{fyLabel(year)}</span>
                <Input
                  inputMode="decimal"
                  disabled={!loaded}
                  aria-label={`${fyLabel(year)} short-term loss`}
                  value={effectiveDraft[year]?.shortTerm ?? ""}
                  onChange={(e) => setCell(year, "shortTerm", e.target.value)}
                  placeholder="0"
                />
                <Input
                  inputMode="decimal"
                  disabled={!loaded}
                  aria-label={`${fyLabel(year)} long-term loss`}
                  value={effectiveDraft[year]?.longTerm ?? ""}
                  onChange={(e) => setCell(year, "longTerm", e.target.value)}
                  placeholder="0"
                />
              </div>
            ))}
          </div>
          <p className="text-muted-foreground text-xs">
            A short-term loss can be set off against any capital gain, a long-term loss only against
            long-term gains. Each loss lasts eight years after the year it arose in. Leave every box
            empty and save to remove the figures.
          </p>
          {loadError && (
            <p className="text-destructive text-sm">
              The saved losses could not be loaded: {errorText(loadError)}
            </p>
          )}
          {error && <p className="text-destructive text-sm">{error}</p>}
        </div>
        <DialogFooter>
          <Button
            variant="outline"
            onClick={() => {
              reset();
              onOpenChange(false);
            }}
          >
            Cancel
          </Button>
          <Button onClick={save} disabled={!loaded || mutation.isPending}>
            Save
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function LossYearRow({ row }: { row: IndianLossCarriedForward }) {
  const st = num(row.shortTerm);
  const lt = num(row.longTerm);
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <span className="text-muted-foreground flex items-center gap-2">
        {fyLabel(row.lossFyStartYear)}
        <Badge variant="outline" className="text-xs font-normal">
          {row.fromReturn ? "from your ITR" : "worked out from your trades"}
        </Badge>
      </span>
      <span className="flex items-center gap-3">
        {st > 0 && (
          <span className="text-loss">
            ST <AmountDisplay value={st} currency="INR" isHidden={false} />
          </span>
        )}
        {lt > 0 && (
          <span className="text-loss">
            LT <AmountDisplay value={lt} currency="INR" isHidden={false} />
          </span>
        )}
        <span className="text-muted-foreground text-xs">
          usable until {fyLabel(row.lastFyStartYear)}
        </span>
      </span>
    </div>
  );
}

/** Earlier years' losses (Section 74): what was set off, what's left, and the form to type them in. */
export function EarlierLossesCard({
  summary,
  filter,
  currentFy,
}: {
  summary: IndianTaxYearSummary;
  filter: AccountScope;
  currentFy: number;
}) {
  const [open, setOpen] = useState(false);
  const stcl = num(summary.stclCarriedForward);
  const ltcl = num(summary.ltclCarriedForward);
  const stclSetOff = num(summary.stclBroughtForwardSetOff);
  const ltclSetOff = num(summary.ltclBroughtForwardSetOff);
  const rows = summary.lossesByYear ?? [];
  const hasLosses = stcl > 0 || ltcl > 0 || stclSetOff > 0 || ltclSetOff > 0;
  const fromReturn = summary.lossesFromReturnFy;
  const section = sectionRef("74", summary.fyStartYear);
  // A hand-picked set of accounts has no figures of its own (they would
  // overlap a portfolio's or all accounts').
  const canEnter = filter.type !== "accounts";

  return (
    <Card
      className={hasLosses ? "border-warning-subtle-border bg-warning-subtle" : undefined}
      data-testid="earlier-losses-card"
    >
      <CardHeader className="pb-2">
        <CardTitle className="flex flex-wrap items-center justify-between gap-2 text-sm font-medium">
          <span className="flex items-center gap-2">
            <Icons.AlertTriangle className="text-warning h-4 w-4" />
            Capital losses carried forward ({section})
          </span>
          {canEnter && (
            <Button size="sm" variant="outline" onClick={() => setOpen(true)}>
              <Icons.Pencil className="me-2 h-4 w-4" />
              Enter losses from your last return
            </Button>
          )}
        </CardTitle>
      </CardHeader>
      <CardContent>
        <div className="space-y-2 text-sm">
          {stclSetOff > 0 && (
            <div className="flex justify-between">
              <span className="text-muted-foreground">
                Earlier short-term loss set off this year
              </span>
              <AmountDisplay value={stclSetOff} currency="INR" isHidden={false} />
            </div>
          )}
          {ltclSetOff > 0 && (
            <div className="flex justify-between">
              <span className="text-muted-foreground">
                Earlier long-term loss set off this year
              </span>
              <AmountDisplay value={ltclSetOff} currency="INR" isHidden={false} />
            </div>
          )}
          {stcl > 0 && (
            <div className="flex justify-between">
              <span className="text-muted-foreground">Short-term loss to carry forward</span>
              <span className="text-loss">
                <AmountDisplay value={stcl} currency="INR" isHidden={false} />
              </span>
            </div>
          )}
          {ltcl > 0 && (
            <div className="flex justify-between">
              <span className="text-muted-foreground">Long-term loss to carry forward</span>
              <span className="text-loss">
                <AmountDisplay value={ltcl} currency="INR" isHidden={false} />
              </span>
            </div>
          )}
          {rows.length > 0 && (
            <div className="space-y-1 border-t pt-2">
              <p className="text-muted-foreground text-xs">
                Left to carry forward, by year of loss
              </p>
              {rows.map((row) => (
                <LossYearRow key={row.lossFyStartYear} row={row} />
              ))}
            </div>
          )}
          <p className="text-muted-foreground pt-1 text-xs">
            {fromReturn != null
              ? `Earlier losses start from the figures you copied from your ${fyLabel(fromReturn)} return; later years are worked out from the sales recorded here.`
              : "Earlier losses are worked out from the sales recorded here. If your history here starts later than your first loss, copy the losses from Schedule CFL of your last return."}{" "}
            A loss is carried forward for eight years; a long-term loss can only be set off against
            long-term gains.{" "}
            {canEnter
              ? "Figures typed in apply to this view only: all accounts, one portfolio or one account."
              : "To use losses from your return, pick all accounts, a portfolio or one account."}
          </p>
        </div>
      </CardContent>
      <EarlierLossesDialog
        key={JSON.stringify(filter)}
        open={open}
        onOpenChange={setOpen}
        filter={filter}
        currentFy={currentFy}
      />
    </Card>
  );
}
