import { getIndianHarvestPlan } from "@/adapters";
import { useAccounts } from "@/hooks/use-accounts";
import { useBalancePrivacy } from "@/hooks/use-balance-privacy";
import { QueryKeys } from "@/lib/query-keys";
import type { AccountScope, IndianHarvestHolding, IndianHarvestPlan } from "@/lib/types";
import { Badge } from "@wealthfolio/ui/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@wealthfolio/ui/components/ui/card";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { Skeleton } from "@wealthfolio/ui/components/ui/skeleton";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@wealthfolio/ui/components/ui/table";
import { AmountDisplay } from "@wealthfolio/ui";
import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { Link } from "react-router-dom";
import { sectionNumber } from "../indian-income-tax";

const num = (value?: string | null) => parseFloat(value ?? "") || 0;

function units(value: string): string {
  return num(value).toLocaleString("en-IN", { maximumFractionDigits: 3 });
}

function shortDate(value?: string | null): string {
  if (!value) return "";
  const date = new Date(`${value}T00:00:00`);
  return date.toLocaleDateString("en-IN", { day: "numeric", month: "short", year: "numeric" });
}

function daysBetween(from?: string | null, to?: string | null): number | null {
  if (!from || !to) return null;
  const ms = new Date(`${to}T00:00:00`).getTime() - new Date(`${from}T00:00:00`).getTime();
  return Math.round(ms / 86_400_000);
}

function Inr({ value }: { value: number }) {
  const { isBalanceHidden } = useBalancePrivacy();
  return <AmountDisplay value={value} currency="INR" isHidden={isBalanceHidden} />;
}

/** Turning-long-term lots that are in gain: waiting moves the gain to long-term. */
export function turningLongTermRows(holdings: IndianHarvestHolding[]) {
  return holdings
    .flatMap((h) =>
      h.turningLongTerm.filter((lot) => num(lot.gain) > 0).map((lot) => ({ holding: h, lot })),
    )
    .sort((a, b) => (a.lot.longTermFrom ?? "").localeCompare(b.lot.longTermFrom ?? ""));
}

/** Holdings with a loss to book, largest loss first. */
export function lossRows(holdings: IndianHarvestHolding[]) {
  return holdings
    .filter((h) => h.lossSale)
    .sort((a, b) => {
      const loss = (h: IndianHarvestHolding) =>
        num(h.lossSale?.shortTermGain) + num(h.lossSale?.longTermGain);
      return loss(a) - loss(b);
    });
}

export function HarvestCard({ filter }: { filter: AccountScope }) {
  const {
    data: plan,
    isLoading,
    error,
  } = useQuery<IndianHarvestPlan, Error>({
    queryKey: QueryKeys.indianHarvestPlan(filter),
    queryFn: () => getIndianHarvestPlan(filter),
  });

  if (isLoading) {
    return <Skeleton className="h-48 w-full" />;
  }
  if (error || !plan) {
    return (
      <Card>
        <CardContent className="text-destructive pt-6 text-sm">
          Could not work out what to sell before 31 March: {error?.message ?? "unknown error"}
        </CardContent>
      </Card>
    );
  }
  if (plan.holdings.length === 0) return null;
  return <HarvestPlanView plan={plan} />;
}

export function HarvestPlanView({ plan }: { plan: IndianHarvestPlan }) {
  const { accounts } = useAccounts();
  const { isBalanceHidden } = useBalancePrivacy();
  const rupees = (value: number) =>
    isBalanceHidden ? "₹••••" : `₹${Math.round(value).toLocaleString("en-IN")}`;
  const accountName = useMemo(() => {
    const names = new Map(accounts.map((a) => [a.id, a.name]));
    return (id: string) => names.get(id) ?? id;
  }, [accounts]);
  const fy = plan.fyStartYear;
  const daysLeft = daysBetween(plan.asOf, plan.yearEnd);
  const room = num(plan.gainRoom);
  const exemptionLeft = num(plan.exemptionLeft);
  const lossesAvailable = num(plan.lossesAvailable);
  const taxableShort = num(plan.taxableShortTermGain);
  const taxableLong = num(plan.taxableLongTermGain);
  const losses = lossRows(plan.holdings);
  const turning = turningLongTermRows(plan.holdings);
  const sec112a = sectionNumber("112A", fy);

  return (
    <Card data-testid="harvest-card">
      <CardHeader className="pb-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-2 text-sm font-medium">
            <Icons.Calendar className="text-muted-foreground h-4 w-4" />
            Before 31 March: gains and losses to book
          </CardTitle>
          {daysLeft !== null && daysLeft >= 0 && (
            <Badge variant="outline" className="text-2xs">
              {daysLeft === 0 ? "Last day of the year" : `${daysLeft} days left`}
            </Badge>
          )}
        </div>
      </CardHeader>
      <CardContent className="space-y-6">
        <div className="grid gap-3 text-sm sm:grid-cols-3">
          <div className="rounded-md border p-3">
            <div className="text-muted-foreground text-xs">
              Long-term gain you can book tax-free
            </div>
            <div className="text-lg font-semibold">
              <Inr value={room} />
            </div>
            <div className="text-muted-foreground text-xs">
              {lossesAvailable > 0
                ? `${rupees(exemptionLeft)} of the Section ${sec112a} exemption, plus ${rupees(lossesAvailable)} of losses a new gain is set off against first`
                : `Left of the Section ${sec112a} exemption`}
            </div>
          </div>
          <div className="rounded-md border p-3">
            <div className="text-muted-foreground text-xs">Short-term gain taxed this year</div>
            <div className="text-lg font-semibold">
              <Inr value={taxableShort} />
            </div>
            <div className="text-muted-foreground text-xs">
              Short-term losses booked now reduce it
            </div>
          </div>
          <div className="rounded-md border p-3">
            <div className="text-muted-foreground text-xs">Long-term gain taxed this year</div>
            <div className="text-lg font-semibold">
              <Inr value={taxableLong} />
            </div>
            <div className="text-muted-foreground text-xs">Any loss booked now reduces it</div>
          </div>
        </div>

        <section className="space-y-2">
          <h3 className="text-sm font-medium">Book tax-free long-term gains</h3>
          {room <= 0 ? (
            <p className="text-muted-foreground text-sm">
              The exemption for this year is used up, so a long-term gain booked now is taxed.
            </p>
          ) : plan.gainPlan.length === 0 ? (
            <p className="text-muted-foreground text-sm">
              None of your holdings has long-term gains on its oldest units right now.
            </p>
          ) : (
            <>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Holding</TableHead>
                    <TableHead>Account</TableHead>
                    <TableHead className="text-end">Sell (oldest first)</TableHead>
                    <TableHead className="text-end">Sale value</TableHead>
                    <TableHead className="text-end">Long-term gain</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {plan.gainPlan.map((sale) => (
                    <TableRow key={`${sale.accountId}-${sale.assetId}`}>
                      <TableCell>
                        <Link
                          to={`/holdings/${encodeURIComponent(sale.assetId)}`}
                          className="hover:underline"
                        >
                          {sale.name}
                        </Link>
                      </TableCell>
                      <TableCell className="text-muted-foreground">
                        {accountName(sale.accountId)}
                      </TableCell>
                      <TableCell className="text-end">{units(sale.quantity)}</TableCell>
                      <TableCell className="text-end">
                        <Inr value={num(sale.value)} />
                      </TableCell>
                      <TableCell className="text-success text-end">
                        <Inr value={num(sale.longTermGain)} />
                      </TableCell>
                    </TableRow>
                  ))}
                  <TableRow className="font-medium">
                    <TableCell colSpan={4}>Total</TableCell>
                    <TableCell className="text-end">
                      <Inr value={num(plan.gainPlanTotal)} />
                    </TableCell>
                  </TableRow>
                </TableBody>
              </Table>
              <p className="text-muted-foreground text-xs">
                Sell these and buy them back on a later day: the gain is tax-free now, and the
                higher purchase price lowers the tax when you sell for good. Sales go oldest units
                first, so each line stops before any short-term units. Brokerage, STT and other
                charges are not included.
              </p>
            </>
          )}
        </section>

        <section className="space-y-2">
          <h3 className="text-sm font-medium">Losses you can book</h3>
          {losses.length === 0 ? (
            <p className="text-muted-foreground text-sm">None of your holdings is at a loss.</p>
          ) : (
            <>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Holding</TableHead>
                    <TableHead>Account</TableHead>
                    <TableHead className="text-end">Sell (oldest first)</TableHead>
                    <TableHead className="text-end">Short-term</TableHead>
                    <TableHead className="text-end">Long-term</TableHead>
                    <TableHead className="text-end">Net</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {losses.map((h) => {
                    const sale = h.lossSale!;
                    const st = num(sale.shortTermGain);
                    const lt = num(sale.longTermGain);
                    return (
                      <TableRow key={`${h.accountId}-${h.assetId}`}>
                        <TableCell>
                          <Link
                            to={`/holdings/${encodeURIComponent(h.assetId)}`}
                            className="hover:underline"
                          >
                            {h.name}
                          </Link>
                        </TableCell>
                        <TableCell className="text-muted-foreground">
                          {accountName(h.accountId)}
                        </TableCell>
                        <TableCell className="text-end">
                          {units(sale.quantity)} of {units(h.quantity)}
                        </TableCell>
                        <TableCell className={`text-end ${st < 0 ? "text-loss" : ""}`}>
                          <Inr value={st} />
                        </TableCell>
                        <TableCell className={`text-end ${lt < 0 ? "text-loss" : ""}`}>
                          <Inr value={lt} />
                        </TableCell>
                        <TableCell className="text-loss text-end">
                          <Inr value={st + lt} />
                        </TableCell>
                      </TableRow>
                    );
                  })}
                </TableBody>
              </Table>
              <p className="text-muted-foreground text-xs">
                {taxableShort + taxableLong > 0
                  ? "A short-term loss is set off against any capital gain; a long-term loss only against long-term gains. "
                  : "You have no taxed gains this year, so a loss booked now is carried forward for up to 8 years. "}
                The units shown are the oldest ones up to where the loss is largest, since sales go
                oldest first. A loss is only carried forward if you file your return by the due
                date.
              </p>
            </>
          )}
        </section>

        {turning.length > 0 && (
          <section className="space-y-2">
            <h3 className="text-sm font-medium">Turning long-term before 31 March</h3>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Holding</TableHead>
                  <TableHead>Account</TableHead>
                  <TableHead>Bought</TableHead>
                  <TableHead>Long-term from</TableHead>
                  <TableHead className="text-end">Units</TableHead>
                  <TableHead className="text-end">Gain now</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {turning.map(({ holding, lot }) => (
                  <TableRow key={lot.lotId}>
                    <TableCell>{holding.name}</TableCell>
                    <TableCell className="text-muted-foreground">
                      {accountName(holding.accountId)}
                    </TableCell>
                    <TableCell>{shortDate(lot.openDate)}</TableCell>
                    <TableCell>{shortDate(lot.longTermFrom)}</TableCell>
                    <TableCell className="text-end">{units(lot.quantity)}</TableCell>
                    <TableCell className="text-end">
                      <Inr value={num(lot.gain)} />
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
            <p className="text-muted-foreground text-xs">
              Sold before that day, these gains are short-term and taxed. Sold on or after it, they
              are long-term and can use the exemption.
            </p>
          </section>
        )}

        {plan.warnings.length > 0 && (
          <ul className="text-muted-foreground list-disc space-y-1 ps-5 text-xs">
            {plan.warnings.map((w, i) => (
              <li key={i}>{w}</li>
            ))}
          </ul>
        )}
        <p className="text-muted-foreground text-xs">
          Values use the latest price{plan.asOf ? ` as of ${shortDate(plan.asOf)}` : ""}, the cost
          without STT, and the 31 Jan 2018 value for older shares. Holdings-mode accounts have no
          purchase lots, so they are not included.
        </p>
      </CardContent>
    </Card>
  );
}
