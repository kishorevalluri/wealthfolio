import { useAccounts } from "@/hooks/use-accounts";
import type { IndianCapitalGainCalculation, IndianSpeculativeTrade } from "@/lib/types";
import { Badge } from "@wealthfolio/ui/components/ui/badge";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@wealthfolio/ui/components/ui/card";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@wealthfolio/ui/components/ui/table";
import { AmountDisplay } from "@wealthfolio/ui";
import { Fragment, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import {
  buildSaleWorkings,
  formatDate,
  gainTypeLabel,
  groupSales,
  type SaleGroup,
} from "../sale-workings";

const COLUMNS = 8;

function Money({ value }: { value: number }) {
  return <AmountDisplay value={value} currency="INR" isHidden={false} />;
}

function SaleWorkings({
  group,
  fyStartYear,
  accountName,
}: {
  group: SaleGroup;
  fyStartYear: number;
  accountName?: string;
}) {
  const blocks = buildSaleWorkings(group, fyStartYear, accountName);
  return (
    <div className="space-y-4 py-2">
      {blocks.map((block, i) => (
        <div key={i} className="space-y-3">
          {block.heading && <h4 className="text-sm font-semibold">{block.heading}</h4>}
          <ol className="space-y-3">
            {block.steps.map((step) => (
              <li key={step.title} className="border-border border-s-2 ps-3">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-xs font-semibold">{step.title}</span>
                  {step.section && (
                    <Badge variant="secondary" className="text-xs font-medium">
                      {step.section}
                    </Badge>
                  )}
                </div>
                {step.lines.map((line) => (
                  <p key={line} className="text-muted-foreground mt-1 text-xs">
                    {line}
                  </p>
                ))}
              </li>
            ))}
          </ol>
        </div>
      ))}
    </div>
  );
}

/**
 * The year's sales, one row per sale. Opening a row shows how its gain was
 * worked out, with the tax section behind each step.
 */
export function SalesWorkingsTable({
  calculations,
  fyStartYear,
  speculativeTrades,
  needsFmv2018,
}: {
  calculations: IndianCapitalGainCalculation[];
  speculativeTrades?: IndianSpeculativeTrade[];
  fyStartYear: number;
  needsFmv2018: (calc: IndianCapitalGainCalculation) => boolean;
}) {
  const groups = useMemo(
    () => groupSales(calculations, speculativeTrades),
    [calculations, speculativeTrades],
  );
  const { accounts } = useAccounts();
  const accountNames = useMemo(
    () => new Map((accounts ?? []).map((a) => [a.id, a.name])),
    [accounts],
  );
  const [open, setOpen] = useState<Set<string>>(new Set());
  const toggle = (key: string) =>
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });

  if (groups.length === 0) return null;
  const allOpen = open.size === groups.length;

  return (
    <Card>
      <CardHeader className="flex flex-row items-start justify-between gap-4 space-y-0">
        <div className="space-y-1">
          <CardTitle className="text-sm font-medium">
            Sales in this year ({groups.length})
          </CardTitle>
          <p className="text-muted-foreground text-xs">
            Open a sale to see how its gain or loss was worked out: which purchases were sold, how
            long they were held, the cost used and the charges, with the tax section for each step.
          </p>
        </div>
        <Button
          variant="outline"
          size="sm"
          onClick={() => setOpen(allOpen ? new Set() : new Set(groups.map((g) => g.key)))}
        >
          {allOpen ? "Close all" : "Open all"}
        </Button>
      </CardHeader>
      <CardContent className="p-0">
        <div className="overflow-x-auto">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead className="w-8" />
                <TableHead>Asset</TableHead>
                <TableHead>Sold on</TableHead>
                <TableHead className="text-end">Units</TableHead>
                <TableHead className="text-end">Sale value</TableHead>
                <TableHead className="text-end">Cost for tax</TableHead>
                <TableHead className="text-end">Gain or loss</TableHead>
                <TableHead>Type of gain</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {groups.map((group) => {
                const isOpen = open.has(group.key);
                const types = [...new Set(group.lots.map((l) => gainTypeLabel(l, fyStartYear)))];
                const missingFmv = group.lots.some(needsFmv2018);
                const accountName = group.accountId ? accountNames.get(group.accountId) : undefined;
                return (
                  <Fragment key={group.key}>
                    <TableRow
                      className="hover:bg-muted/50 cursor-pointer"
                      onClick={() => toggle(group.key)}
                    >
                      <TableCell className="w-8">
                        <Button
                          variant="ghost"
                          size="icon"
                          className="h-6 w-6"
                          aria-expanded={isOpen}
                          aria-label={isOpen ? "Hide workings" : "Show how this was worked out"}
                          onClick={(e) => {
                            e.stopPropagation();
                            toggle(group.key);
                          }}
                        >
                          {isOpen ? (
                            <Icons.ChevronDown className="h-4 w-4" />
                          ) : (
                            <Icons.ChevronRight className="h-4 w-4 rtl:rotate-180" />
                          )}
                        </Button>
                      </TableCell>
                      <TableCell className="text-xs">
                        <div className="flex flex-col items-start">
                          <Link
                            to={`/holdings/${encodeURIComponent(group.assetId)}`}
                            className="font-medium hover:underline"
                            onClick={(e) => e.stopPropagation()}
                          >
                            {group.assetName}
                          </Link>
                          {(group.assetSymbol || group.isin) && (
                            <span className="text-muted-foreground text-2xs">
                              {[group.assetSymbol, group.isin].filter(Boolean).join(" • ")}
                            </span>
                          )}
                          {group.lots.length > 1 && (
                            <span className="text-muted-foreground text-2xs">
                              {group.lots.length} purchases matched
                            </span>
                          )}
                          {missingFmv && (
                            <Badge variant="destructive" className="text-2xs mt-1">
                              No 31 Jan 2018 price
                            </Badge>
                          )}
                        </div>
                      </TableCell>
                      <TableCell className="text-xs">{formatDate(group.saleDate)}</TableCell>
                      <TableCell className="text-end text-xs">
                        {group.quantity.toLocaleString("en-IN", { maximumFractionDigits: 4 })}
                      </TableCell>
                      <TableCell className="text-end text-xs">
                        <Money value={group.saleValue} />
                      </TableCell>
                      <TableCell className="text-end text-xs">
                        <Money value={group.costForTax} />
                      </TableCell>
                      <TableCell
                        className={`text-end text-xs font-medium ${group.gain < 0 ? "text-loss" : "text-gain"}`}
                      >
                        <Money value={group.gain} />
                      </TableCell>
                      <TableCell className="text-xs">
                        <div className="flex flex-col items-start gap-1">
                          {types.map((t) => (
                            <span key={t}>{t}</span>
                          ))}
                        </div>
                      </TableCell>
                    </TableRow>
                    {isOpen && (
                      <TableRow className="bg-muted/30 hover:bg-muted/30">
                        <TableCell />
                        <TableCell colSpan={COLUMNS - 1}>
                          <SaleWorkings
                            group={group}
                            fyStartYear={fyStartYear}
                            accountName={accountName}
                          />
                        </TableCell>
                      </TableRow>
                    )}
                  </Fragment>
                );
              })}
            </TableBody>
          </Table>
        </div>
      </CardContent>
    </Card>
  );
}
