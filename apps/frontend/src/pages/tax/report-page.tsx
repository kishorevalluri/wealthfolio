import { getIndianReport } from "@/adapters";
import { useAccounts } from "@/hooks/use-accounts";
import { useBalancePrivacy } from "@/hooks/use-balance-privacy";
import { useAccountScopeStore } from "@/lib/account-scope-store";
import type { IndianCapitalGainCalculation, IndianReport } from "@/lib/types";
import { Button } from "@wealthfolio/ui/components/ui/button";
import { Icons } from "@wealthfolio/ui/components/ui/icons";
import { useQuery } from "@tanstack/react-query";
import { useNavigate, useSearchParams } from "react-router-dom";
import { sectionNumber } from "./indian-income-tax";
import { buildSaleWorkings, formatDate, groupSales } from "./sale-workings";
import { exemptionLimitFor, walkRowKey, walkRowLines, walkRowTitle } from "./tax-walk";

const num = (value?: string | null) => parseFloat(value ?? "") || 0;

function fyLabel(fy: number): string {
  return `FY ${fy}-${String(fy + 1).slice(2)}`;
}

function longDate(value?: string | null): string {
  if (!value) return "";
  return new Date(`${value}T00:00:00`).toLocaleDateString("en-IN", {
    day: "numeric",
    month: "short",
    year: "numeric",
  });
}

function currentFY(): number {
  const now = new Date();
  return now.getMonth() >= 3 ? now.getFullYear() : now.getFullYear() - 1;
}

const SECTION_LABEL: Record<IndianCapitalGainCalculation["taxSection"], string> = {
  sec111a: "111A",
  sec112a: "112A",
  sec112: "112",
  sec50aa: "50AA",
  slab_stcg: "Slab",
  sec10_38: "10(38)",
};

/** The portfolio and tax report on a plain page, to print or save as PDF. */
export default function TaxReportPage() {
  const [params] = useSearchParams();
  const navigate = useNavigate();
  const fy = parseInt(params.get("fy") ?? "") || currentFY();
  const filter = useAccountScopeStore((state) => state.scope);
  const { data, isLoading, error } = useQuery<IndianReport, Error>({
    queryKey: ["indianReport", filter, fy],
    queryFn: () => getIndianReport(filter, fy),
  });

  return (
    <div className="bg-background text-foreground min-h-screen print:bg-transparent">
      <div className="mx-auto max-w-5xl space-y-6 p-6 print:max-w-none print:p-0">
        <div className="flex items-center justify-between gap-2 print:hidden">
          <Button variant="outline" size="sm" onClick={() => navigate("/tax")}>
            <Icons.ArrowLeft className="me-2 h-4 w-4 rtl:rotate-180" />
            Back to Tax
          </Button>
          <Button size="sm" disabled={!data} onClick={() => window.print()}>
            <Icons.Download className="me-2 h-4 w-4" />
            Print or save as PDF
          </Button>
        </div>
        {isLoading && <p className="text-muted-foreground text-sm">Preparing the report…</p>}
        {error && (
          <p className="text-destructive text-sm">Could not build the report: {error.message}</p>
        )}
        {data && <ReportView report={data} />}
      </div>
    </div>
  );
}

export function ReportView({ report }: { report: IndianReport }) {
  const { isBalanceHidden } = useBalancePrivacy();
  const inr = (value?: string | number | null) => {
    if (isBalanceHidden) return "₹••••";
    const n = typeof value === "number" ? value : num(value);
    return n.toLocaleString("en-IN", {
      style: "currency",
      currency: "INR",
      maximumFractionDigits: 0,
    });
  };
  const pct = (value?: string | null) =>
    value == null || value === ""
      ? ""
      : `${(num(value) * 100).toLocaleString("en-IN", { maximumFractionDigits: 1 })}%`;
  const qty = (value: string) => num(value).toLocaleString("en-IN", { maximumFractionDigits: 3 });
  const t = report.tax;
  const os = t.otherSources;
  const fy = report.fyStartYear;
  const sales = [...t.calculations].sort((a, b) =>
    (a.disposalDate + (a.assetName ?? "")).localeCompare(b.disposalDate + (b.assetName ?? "")),
  );

  const summaryRows: [string, string][] = [
    ["Value of holdings", inr(report.totalValue)],
    ["Cost of holdings", inr(report.totalCost)],
    ["Unrealised gain", inr(report.totalUnrealisedGain)],
    ["Return a year on units held (XIRR)", pct(report.xirr) || "Not available"],
    ["Short-term capital gain of the year", inr(t.stcgTotal)],
    ["Long-term capital gain of the year", inr(t.ltcgTotal)],
    [`Section ${sectionNumber("112A", fy)} exemption used`, inr(t.sec112aExemptionApplied)],
    ["Estimated tax on capital gains, with cess", inr(t.estimatedTotalTax)],
    ["Dividends (before TDS)", inr(os?.dividendsGross)],
    ["Interest (before TDS)", inr(os?.interestGross)],
    ["TDS on dividends and interest", inr(num(os?.dividendsTds) + num(os?.interestTds))],
  ];
  const pf = t.providentFund;
  if (pf && (pf.hasEpf || pf.hasPpf)) {
    summaryRows.push(
      [
        `PPF and EPF for Section ${sectionNumber("80C", fy)} (old regime, capped)`,
        inr(pf.sec80cCapped),
      ],
      ["EPF interest taxed as other income", inr(pf.epfTaxableInterest)],
      [
        "PPF and EPF interest, tax-free",
        inr(num(pf.ppfInterestExempt) + num(pf.epfInterestExempt)),
      ],
    );
  }

  const th = "border-b px-2 py-1 text-start font-medium";
  const thEnd = "border-b px-2 py-1 text-end font-medium";
  const td = "border-b px-2 py-1";
  const tdEnd = "border-b px-2 py-1 text-end tabular-nums";

  return (
    <article className="space-y-8 text-sm print:text-xs" data-testid="tax-report">
      <header className="space-y-1">
        <h1 className="text-2xl font-semibold">Portfolio and tax report, {fyLabel(fy)}</h1>
        <p className="text-muted-foreground">
          Holdings valued on {longDate(report.asOf)}. Capital gains and income for 1 Apr {fy} to 31
          Mar {fy + 1}.
        </p>
      </header>

      <section className="break-inside-avoid space-y-2">
        <h2 className="text-lg font-semibold">Summary</h2>
        <table className="w-full max-w-xl border-collapse">
          <tbody>
            {summaryRows.map(([label, value]) => (
              <tr key={label}>
                <td className={td}>{label}</td>
                <td className={tdEnd}>{value}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>

      <section className="space-y-2">
        <h2 className="text-lg font-semibold">Holdings</h2>
        <table className="w-full border-collapse">
          <thead>
            <tr>
              <th className={th}>Holding</th>
              <th className={th}>Account</th>
              <th className={thEnd}>Quantity</th>
              <th className={thEnd}>Cost</th>
              <th className={thEnd}>Value</th>
              <th className={thEnd}>Gain</th>
              <th className={thEnd}>Short-term</th>
              <th className={thEnd}>Long-term</th>
              <th className={thEnd}>XIRR</th>
              <th className={thEnd}>Weight</th>
            </tr>
          </thead>
          <tbody>
            {report.holdings.map((h) => (
              <tr key={`${h.accountId}-${h.assetId}`} className="break-inside-avoid">
                <td className={td}>
                  {h.name}
                  {h.isin && <div className="text-muted-foreground text-xs">{h.isin}</div>}
                </td>
                <td className={td}>{h.accountName}</td>
                <td className={tdEnd}>{h.kind === "Cash" ? "" : qty(h.quantity)}</td>
                <td className={tdEnd}>{inr(h.cost)}</td>
                <td className={tdEnd}>{inr(h.value)}</td>
                <td className={tdEnd}>{inr(h.unrealisedGain)}</td>
                <td className={tdEnd}>{h.shortTermGain != null ? inr(h.shortTermGain) : ""}</td>
                <td className={tdEnd}>{h.longTermGain != null ? inr(h.longTermGain) : ""}</td>
                <td className={tdEnd}>{pct(h.xirr)}</td>
                <td className={tdEnd}>{pct(h.weight)}</td>
              </tr>
            ))}
            <tr className="font-semibold">
              <td className={td} colSpan={3}>
                Total
              </td>
              <td className={tdEnd}>{inr(report.totalCost)}</td>
              <td className={tdEnd}>{inr(report.totalValue)}</td>
              <td className={tdEnd}>{inr(report.totalUnrealisedGain)}</td>
              <td className={tdEnd}>{inr(report.totalShortTermGain)}</td>
              <td className={tdEnd}>{inr(report.totalLongTermGain)}</td>
              <td className={tdEnd}>{pct(report.xirr)}</td>
              <td className={tdEnd} />
            </tr>
          </tbody>
        </table>
        <p className="text-muted-foreground text-xs">
          Short-term and long-term gains are for tax: cost without STT, and the 31 Jan 2018 value
          for older shares. XIRR is the return a year on the units still held, from their purchase
          dates and costs. Holdings-mode accounts have no purchase lots, so they show neither.
        </p>
      </section>

      <section className="space-y-2">
        <h2 className="text-lg font-semibold">Capital gains, {fyLabel(fy)}</h2>
        {sales.length === 0 ? (
          <p className="text-muted-foreground">No sales in this financial year.</p>
        ) : (
          <table className="w-full border-collapse">
            <thead>
              <tr>
                <th className={th}>Holding</th>
                <th className={th}>Section</th>
                <th className={thEnd}>Quantity</th>
                <th className={th}>Bought</th>
                <th className={th}>Sold</th>
                <th className={thEnd}>Sale value</th>
                <th className={thEnd}>Cost for tax</th>
                <th className={thEnd}>Gain</th>
              </tr>
            </thead>
            <tbody>
              {sales.map((c) => (
                <tr key={c.disposalId} className="break-inside-avoid">
                  <td className={td}>{c.assetName}</td>
                  <td className={td}>{sectionNumber(SECTION_LABEL[c.taxSection], fy)}</td>
                  <td className={tdEnd}>{qty(c.quantity ?? "0")}</td>
                  <td className={td}>{longDate(c.acquisitionDate)}</td>
                  <td className={td}>{longDate(c.disposalDate)}</td>
                  <td className={tdEnd}>{inr(c.proceeds)}</td>
                  <td className={tdEnd}>{inr(c.deemedCost)}</td>
                  <td className={tdEnd}>{inr(c.grossGain)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      <ReportWorkings report={report} hidden={isBalanceHidden} />

      <section className="space-y-2">
        <h2 className="text-lg font-semibold">Dividends, {fyLabel(fy)}</h2>
        {!os || os.dividendsByAsset.length === 0 ? (
          <p className="text-muted-foreground">No dividends in this financial year.</p>
        ) : (
          <table className="w-full max-w-3xl border-collapse">
            <thead>
              <tr>
                <th className={th}>Holding</th>
                <th className={thEnd}>Before TDS</th>
                <th className={thEnd}>TDS</th>
              </tr>
            </thead>
            <tbody>
              {os.dividendsByAsset.map((d) => (
                <tr key={d.assetId} className="break-inside-avoid">
                  <td className={td}>{d.name || d.assetId}</td>
                  <td className={tdEnd}>{inr(d.gross)}</td>
                  <td className={tdEnd}>{inr(d.tds)}</td>
                </tr>
              ))}
              <tr className="font-semibold">
                <td className={td}>Total</td>
                <td className={tdEnd}>{inr(os.dividendsGross)}</td>
                <td className={tdEnd}>{inr(os.dividendsTds)}</td>
              </tr>
            </tbody>
          </table>
        )}
      </section>

      <p className="text-muted-foreground text-xs">
        Estimates from the trades recorded in Wealthfolio. Check them with a chartered accountant
        before filing your return.
      </p>
    </article>
  );
}

/** How each sale's gain and the year's tax were worked out, for the printed report. */
function ReportWorkings({ report, hidden }: { report: IndianReport; hidden: boolean }) {
  const { accounts } = useAccounts();
  const t = report.tax;
  const fy = report.fyStartYear;
  if (t.calculations.length === 0) return null;
  if (hidden) {
    return (
      <section className="space-y-2">
        <h2 className="text-lg font-semibold">How the gains and tax were worked out</h2>
        <p className="text-muted-foreground">Show balances to include the workings.</p>
      </section>
    );
  }
  // Every account, not only those still holding something: a sale can empty one.
  const accountNames = new Map([
    ...report.holdings.map((h) => [h.accountId, h.accountName] as const),
    ...(accounts ?? []).map((a) => [a.id, a.name] as const),
  ]);
  const sales = groupSales(t.calculations, t.speculativeTrades).sort((a, b) =>
    (a.saleDate + a.assetName).localeCompare(b.saleDate + b.assetName),
  );
  const limit = exemptionLimitFor(fy);
  const inr = (n: number) =>
    n.toLocaleString("en-IN", { style: "currency", currency: "INR", maximumFractionDigits: 2 });
  return (
    <>
      {(t.taxWalk ?? []).length > 0 && (
        <section className="space-y-3">
          <h2 className="text-lg font-semibold">How the tax adds up, {fyLabel(fy)}</h2>
          {(t.taxWalk ?? []).map((row) => (
            <div key={walkRowKey(row)} className="break-inside-avoid space-y-1">
              <h3 className="font-semibold">{walkRowTitle(row, fy)}</h3>
              {walkRowLines(row, fy, limit, t.taxWalk ?? []).map((line) => (
                <div
                  key={line.label}
                  className={`flex justify-between gap-4 ${line.sign === "=" ? "font-semibold" : ""}`}
                >
                  <span>
                    {line.sign} {line.label}
                    {line.section ? ` (${line.section})` : ""}
                  </span>
                  <span className="tabular-nums">{inr(line.amount)}</span>
                </div>
              ))}
              {parseFloat(row.rate) > 0 && parseFloat(row.lossPassedOn) === 0 && (
                <div className="flex justify-between gap-4">
                  <span>
                    Tax at{" "}
                    {(parseFloat(row.rate) * 100).toLocaleString("en-IN", {
                      maximumFractionDigits: 1,
                    })}
                    %
                  </span>
                  <span className="tabular-nums">{inr(parseFloat(row.tax) || 0)}</span>
                </div>
              )}
            </div>
          ))}
          <div className="flex justify-between gap-4 border-t pt-1 font-semibold">
            <span>Estimated tax on capital gains, with 4% cess, before surcharge and rebates</span>
            <span className="tabular-nums">{inr(parseFloat(t.estimatedTotalTax) || 0)}</span>
          </div>
        </section>
      )}

      <section className="space-y-4">
        <h2 className="text-lg font-semibold">How each sale was worked out</h2>
        {sales.map((group) => (
          <div key={group.key} className="space-y-2 border-b pb-3">
            <h3 className="font-semibold">
              {group.assetName}, sold {formatDate(group.saleDate)}: {inr(group.gain)}
            </h3>
            {buildSaleWorkings(
              group,
              fy,
              group.accountId ? accountNames.get(group.accountId) : undefined,
            ).map((block, i) => (
              <div key={i} className="space-y-1">
                {block.heading && <h4 className="font-medium">{block.heading}</h4>}
                {block.steps.map((step) => (
                  <div key={step.title} className="break-inside-avoid">
                    <span className="font-medium">
                      {step.title}
                      {step.section ? ` (${step.section})` : ""}:
                    </span>{" "}
                    {step.lines.join(" ")}
                  </div>
                ))}
              </div>
            ))}
          </div>
        ))}
      </section>
    </>
  );
}
