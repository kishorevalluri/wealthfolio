import type { ReturnData } from "@/lib/types";
import { Card, CardContent, CardHeader, CardTitle } from "@wealthfolio/ui/components/ui/card";
import { ToggleGroup, ToggleGroupItem } from "@wealthfolio/ui/components/ui/toggle-group";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@wealthfolio/ui/components/ui/table";
import { cn } from "@wealthfolio/ui/lib/utils";
import { useNumberFormatting } from "@wealthfolio/ui";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";

export type ReturnPeriod = "month" | "quarter" | "year" | "financialYear";

export interface PeriodReturn {
  /** Sortable key, e.g. "2026-12", "2026-Q4", "2026", "FY2026". */
  key: string;
  label: string;
  value: number;
}

const PERIODS: ReturnPeriod[] = ["month", "quarter", "year", "financialYear"];

function periodOf(date: string, period: ReturnPeriod): { key: string; label: string } {
  const year = Number(date.slice(0, 4));
  const month = Number(date.slice(5, 7));
  switch (period) {
    case "month": {
      const label = new Date(year, month - 1, 1).toLocaleDateString(undefined, {
        month: "short",
        year: "numeric",
      });
      return { key: date.slice(0, 7), label };
    }
    case "quarter": {
      const q = Math.ceil(month / 3);
      return { key: `${year}-Q${q}`, label: `Q${q} ${year}` };
    }
    case "year":
      return { key: String(year), label: String(year) };
    case "financialYear": {
      // Indian financial year: April to March.
      const start = month >= 4 ? year : year - 1;
      return {
        key: `FY${start}`,
        label: `FY ${start}-${String(start + 1).slice(2)}`,
      };
    }
  }
}

/**
 * Return of each period from a cumulative return series: the growth from the
 * last value of the previous period (or the first value) to the period's
 * last value. Newest period first.
 */
export function periodReturns(series: ReturnData[], period: ReturnPeriod): PeriodReturn[] {
  const points = series
    .map((p) => ({ date: p.date.slice(0, 10), value: Number(p.value) }))
    .filter((p) => Number.isFinite(p.value))
    .sort((a, b) => a.date.localeCompare(b.date));
  if (points.length < 2) return [];
  const out: PeriodReturn[] = [];
  let base = 1 + points[0].value;
  let current = periodOf(points[0].date, period);
  let last = base;
  // The first period starts at its first point, so a lone point has no return.
  let moved = false;
  const close = () => {
    if (base !== 0 && moved) out.push({ ...current, value: last / base - 1 });
    base = last;
  };
  for (const p of points.slice(1)) {
    const next = periodOf(p.date, period);
    if (next.key !== current.key) {
      close();
      current = next;
    }
    moved = true;
    last = 1 + p.value;
  }
  close();
  return out.reverse();
}

interface SeriesInput {
  id: string;
  name: string;
  returns: ReturnData[];
}

export function ReturnsByPeriodCard({ series }: { series: SeriesInput[] | undefined }) {
  const { t } = useTranslation();
  const { formatPercent } = useNumberFormatting();
  const [period, setPeriod] = useState<ReturnPeriod>("month");

  const { rows, columns } = useMemo(() => {
    const columns = (series ?? []).map((s) => ({
      id: s.id,
      name: s.name,
      byKey: new Map(periodReturns(s.returns, period).map((r) => [r.key, r])),
    }));
    const labels = new Map<string, string>();
    for (const c of columns) for (const r of c.byKey.values()) labels.set(r.key, r.label);
    const rows = [...labels.entries()]
      .sort((a, b) => b[0].localeCompare(a[0]))
      .map(([key, label]) => ({ key, label }));
    return { rows, columns };
  }, [series, period]);

  if (!rows.length) return null;

  return (
    <Card data-testid="returns-by-period">
      <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2 pb-2">
        <CardTitle className="text-base">{t("performance:returns_by_period.title")}</CardTitle>
        <ToggleGroup
          value={[period]}
          onValueChange={(value) => {
            const next = value[0] as ReturnPeriod | undefined;
            if (next) setPeriod(next);
          }}
          size="sm"
          variant="outline"
        >
          {PERIODS.map((p) => (
            <ToggleGroupItem key={p} value={p} className="text-xs">
              {t(`performance:returns_by_period.${p}`)}
            </ToggleGroupItem>
          ))}
        </ToggleGroup>
      </CardHeader>
      <CardContent className="space-y-2">
        <div className="max-h-96 overflow-auto">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("performance:returns_by_period.period")}</TableHead>
                {columns.map((c) => (
                  <TableHead key={c.id} className="text-end">
                    {c.name}
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((row) => (
                <TableRow key={row.key}>
                  <TableCell className="whitespace-nowrap">{row.label}</TableCell>
                  {columns.map((c) => {
                    const r = c.byKey.get(row.key);
                    return (
                      <TableCell
                        key={c.id}
                        className={cn(
                          "text-end tabular-nums",
                          r && r.value > 0 && "text-success",
                          r && r.value < 0 && "text-destructive",
                        )}
                      >
                        {r ? formatPercent(r.value) : ""}
                      </TableCell>
                    );
                  })}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
        <p className="text-muted-foreground text-xs">{t("performance:returns_by_period.note")}</p>
      </CardContent>
    </Card>
  );
}
