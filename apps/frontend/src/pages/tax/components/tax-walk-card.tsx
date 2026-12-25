import type { IndianCapitalGainCalculation, IndianTaxYearSummary } from "@/lib/types";
import { Badge } from "@wealthfolio/ui/components/ui/badge";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@wealthfolio/ui/components/ui/card";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { AmountDisplay } from "@wealthfolio/ui";
import { useMemo, useState } from "react";
import { sectionRef } from "../indian-income-tax";
import { formatDate, groupSales, type SaleGroup } from "../sale-workings";
import {
  calcWalkKey,
  exemptionLimitFor,
  walkRowKey,
  walkRowLines,
  walkRowTitle,
  type WalkLine,
} from "../tax-walk";

const num = (value?: string | number | null): number => {
  const n = typeof value === "number" ? value : parseFloat(value ?? "");
  return Number.isFinite(n) ? n : 0;
};

function Money({ value }: { value: number }) {
  return <AmountDisplay value={value} currency="INR" isHidden={false} />;
}

function SectionBadge({ section }: { section?: string }) {
  if (!section) return null;
  return (
    <Badge variant="secondary" className="text-xs font-medium">
      {section}
    </Badge>
  );
}

function Line({ line }: { line: WalkLine }) {
  const total = line.sign === "=";
  return (
    <div
      className={`flex items-start justify-between gap-4 text-sm ${total ? "border-border border-t pt-2 font-semibold" : ""}`}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-muted-foreground w-4 text-center">{line.sign}</span>
        <span className={total ? "" : "text-muted-foreground"}>{line.label}</span>
        <SectionBadge section={line.section} />
      </div>
      <span className="whitespace-nowrap">
        <Money value={line.amount} />
      </span>
    </div>
  );
}

function SalesBehind({ sales }: { sales: SaleGroup[] }) {
  return (
    <ul className="space-y-1 ps-6 text-xs">
      {sales.map((sale) => (
        <li key={sale.key} className="flex justify-between gap-4">
          <span className="text-muted-foreground">
            {sale.assetName}: {sale.quantity.toLocaleString("en-IN", { maximumFractionDigits: 4 })}{" "}
            sold {formatDate(sale.saleDate)}
            {sale.lots.length > 1 ? ` (${sale.lots.length} purchases)` : ""}
          </span>
          <span className={sale.gain < 0 ? "text-loss" : "text-gain"}>
            <Money value={sale.gain} />
          </span>
        </li>
      ))}
    </ul>
  );
}

/**
 * How the year's capital gains add up to the tax: each type of gain, then the
 * losses set off against it, earlier years' losses, the yearly exemption, and
 * the tax, with the section for each step.
 */
export function TaxWalkCard({ summary }: { summary: IndianTaxYearSummary }) {
  const fy = summary.fyStartYear;
  const rows = summary.taxWalk ?? [];
  const [open, setOpen] = useState<Set<string>>(new Set());
  // The parts of each sale taxed in a block, grouped back into sales.
  const salesByKey = useMemo(() => {
    const byKey = new Map<string, IndianCapitalGainCalculation[]>();
    for (const calc of summary.calculations) {
      const k = calcWalkKey(calc);
      if (!k) continue;
      byKey.set(k, [...(byKey.get(k) ?? []), calc]);
    }
    return new Map([...byKey].map(([k, calcs]) => [k, groupSales(calcs)]));
  }, [summary.calculations]);

  const exempt1038Amount = num(summary.exemptLtcgSec1038);
  if (rows.length === 0 && exempt1038Amount === 0) return null;

  const ref = (s: string) => sectionRef(s, fy);
  const limit = exemptionLimitFor(fy);
  const specialTax = num(summary.estimatedStcgTax) + num(summary.estimatedLtcgTax);
  const cess = num(summary.healthEducationCess);
  const slabTaxable = num(summary.stcgSlabNet);
  const exempt1038 = exempt1038Amount;
  const stcf = num(summary.stclCarriedForward);
  const ltcf = num(summary.ltclCarriedForward);
  const toggle = (k: string) =>
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(k)) next.delete(k);
      else next.add(k);
      return next;
    });

  return (
    <Card>
      <CardHeader className="pb-2">
        <CardTitle className="text-sm font-medium">How your tax adds up</CardTitle>
        <p className="text-muted-foreground text-xs">
          Gains are grouped by how they are taxed. Losses are taken off first within each group,
          then against other groups ({ref("70")}), then earlier years' losses ({ref("74")}), then
          the yearly exemption on long-term share gains ({ref("112A")}).
        </p>
      </CardHeader>
      <CardContent className="space-y-5">
        {rows.map((row) => {
          const k = walkRowKey(row);
          const sales = salesByKey.get(k) ?? [];
          const isOpen = open.has(k);
          const rate = num(row.rate);
          return (
            <div key={k} className="space-y-2">
              <h4 className="text-sm font-semibold">{walkRowTitle(row, fy)}</h4>
              {walkRowLines(row, fy, limit, rows).map((line) => (
                <Line key={line.label} line={line} />
              ))}
              {num(row.lossPassedOn) === 0 && (
                <div className="flex justify-between gap-4 text-sm">
                  <span className="text-muted-foreground ps-6">
                    {rate > 0
                      ? `Tax at ${(rate * 100).toLocaleString("en-IN", { maximumFractionDigits: 1 })}%`
                      : "Added to your income and taxed at your slab rate (see the regime comparison)"}
                  </span>
                  {rate > 0 && (
                    <span className="font-semibold whitespace-nowrap">
                      <Money value={num(row.tax)} />
                    </span>
                  )}
                </div>
              )}
              {sales.length > 0 && (
                <>
                  <Button
                    variant="link"
                    size="sm"
                    className="h-auto p-0 ps-6 text-xs"
                    aria-expanded={isOpen}
                    onClick={() => toggle(k)}
                  >
                    {isOpen ? (
                      <Icons.ChevronDown className="me-1 h-3 w-3" />
                    ) : (
                      <Icons.ChevronRight className="me-1 h-3 w-3 rtl:rotate-180" />
                    )}
                    {isOpen ? "Hide" : "Show"} the {sales.length}{" "}
                    {sales.length === 1 ? "sale" : "sales"} behind this
                  </Button>
                  {isOpen && <SalesBehind sales={sales} />}
                </>
              )}
            </div>
          );
        })}

        {exempt1038 !== 0 && (
          <div className="flex justify-between gap-4 text-sm">
            <span className="text-muted-foreground">
              Long-term gains on shares sold before 1 Apr 2018, exempt (Sec 10(38))
            </span>
            <Money value={exempt1038} />
          </div>
        )}

        <div className="border-border space-y-2 border-t pt-3">
          <div className="flex justify-between gap-4 text-sm">
            <span className="text-muted-foreground">
              Tax on capital gains at special rates ({ref("111A")}, {ref("112A")}, {ref("112")})
            </span>
            <Money value={specialTax} />
          </div>
          <div className="flex justify-between gap-4 text-sm">
            <span className="text-muted-foreground">+ Health and education cess, 4%</span>
            <Money value={cess} />
          </div>
          <div className="flex justify-between gap-4 text-sm font-semibold">
            <span>= Estimated tax on capital gains, before surcharge and rebates</span>
            <Money value={num(summary.estimatedTotalTax)} />
          </div>
          <p className="text-muted-foreground text-xs">
            {slabTaxable > 0 && (
              <>
                Plus <Money value={slabTaxable} /> of short-term gains added to your income at slab
                rates.{" "}
              </>
            )}
            The final tax depends on your other income: if it is below the basic exemption limit,
            the unused limit reduces these gains, a rebate ({ref("87A")}) may apply, and surcharge
            applies on high incomes. The regime comparison works this out.
          </p>
          {(stcf > 0 || ltcf > 0) && (
            <p className="text-muted-foreground text-xs">
              Losses carried forward to next year ({ref("74")}): short-term <Money value={stcf} />,
              long-term <Money value={ltcf} />. File your return by the due date to keep them.
            </p>
          )}
        </div>
      </CardContent>
    </Card>
  );
}
