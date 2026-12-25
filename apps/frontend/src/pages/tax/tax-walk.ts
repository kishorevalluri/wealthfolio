// The year's walk from capital gains to tax, in plain words with the tax
// section on every line: gains of each type, losses netted and set off,
// earlier years' losses, the Section 112A exemption, and the tax.

import type { IndianCapitalGainCalculation, IndianTaxWalkRow } from "@/lib/types";
import { sectionRef } from "./indian-income-tax";

const num = (value?: string | number | null): number => {
  const n = typeof value === "number" ? value : parseFloat(value ?? "");
  return Number.isFinite(n) ? n : 0;
};

function percent(rate: number): string {
  return `${(rate * 100).toLocaleString("en-IN", { maximumFractionDigits: 1 })}%`;
}

/** Identifies the gains taxed one way: a section at a rate, or slab rate. */
function key(section: string | null, rate: number): string {
  return `${section ?? "slab"}:${Math.round(rate * 1000)}`;
}

export function walkRowKey(row: IndianTaxWalkRow): string {
  return key(row.section, num(row.rate));
}

/** The walk row a sale's gain belongs to; null for exempt sales. */
export function calcWalkKey(calc: IndianCapitalGainCalculation): string | null {
  switch (calc.taxSection) {
    case "sec10_38":
      return null;
    case "sec50aa":
    case "slab_stcg":
      return key(null, 0);
    default:
      return key(calc.taxSection, num(calc.applicableTaxRate));
  }
}

/** "Long-term on shares and equity funds, 12.5%, Sec 112A" and the like. */
export function walkRowTitle(row: IndianTaxWalkRow, fyStartYear: number): string {
  const rate = num(row.rate);
  const ref = (s: string) => sectionRef(s, fyStartYear);
  const when = row.beforeBudget2024 ? ", sold before 23 Jul 2024" : "";
  switch (row.section) {
    case "sec111a":
      return `Short-term on shares and equity funds, ${percent(rate)}${when}, ${ref("111A")}`;
    case "sec112a":
      return `Long-term on shares and equity funds, ${percent(rate)}${when}, ${ref("112A")}`;
    case "sec112":
      if (rate === 0.2) {
        return `Long-term on other assets, 20% on cost indexed for inflation where the index is known${when}, ${ref("112")}`;
      }
      if (rate === 0.1) {
        return `Long-term on other assets, 10% without indexation${when}, ${ref("112")}`;
      }
      return `Long-term on other assets, ${percent(rate)}${when}, ${ref("112")}`;
    default:
      return `Short-term taxed at your slab rate, ${ref("2(42A)")}`;
  }
}

/** One line of a walk row: a label, an amount to add or take off, and its section. */
export interface WalkLine {
  label: string;
  amount: number;
  section?: string;
  /** "+" gains, "−" taken off, "=" the result, "→" a loss carried to other gains */
  sign: "+" | "−" | "=" | "→";
}

/**
 * The lines of one walk row, leaving out steps that took nothing. `allRows`
 * tells how much of a loss passed on was used by other gains.
 */
export function walkRowLines(
  row: IndianTaxWalkRow,
  fyStartYear: number,
  exemptionLimit: number,
  allRows: IndianTaxWalkRow[] = [row],
): WalkLine[] {
  const ref = (s: string) => sectionRef(s, fyStartYear);
  const lines: WalkLine[] = [];
  const add = (sign: WalkLine["sign"], label: string, amount: number, section?: string) => {
    if (amount !== 0 || sign === "=") lines.push({ sign, label, amount, section });
  };
  const term = row.longTerm ? "long-term" : "short-term";
  add("+", "Gains of this type", num(row.gains), ref("48"));
  add("−", "Losses of this type, netted first", num(row.losses), ref("70"));
  const passed = num(row.lossPassedOn);
  if (passed > 0) {
    // This year's losses of the same term passed on, and how much other gains took.
    const sameTerm = allRows.filter((r) => r.longTerm === row.longTerm);
    const passedTotal = sameTerm.reduce((sum, r) => sum + num(r.lossPassedOn), 0);
    const used = allRows.reduce(
      (sum, r) => sum + num(row.longTerm ? r.ltLossSetOff : r.stLossSetOff),
      0,
    );
    const against = row.longTerm
      ? "other long-term gains"
      : "other short-term gains, then long-term gains";
    let label: string;
    if (used <= 0) {
      label = `Loss left over. No other gains to set it against, so it is carried forward (${ref("74")})`;
    } else if (used + 0.005 < passedTotal) {
      label = `Loss left over, set off against ${against}; the rest is carried forward (${ref("74")})`;
    } else {
      label = `Loss left over, set off against ${against}`;
    }
    add("→", label, passed, ref("70"));
    return lines;
  }
  add("−", "This year's short-term losses of other types", num(row.stLossSetOff), ref("70"));
  add("−", "This year's long-term losses of other types", num(row.ltLossSetOff), ref("70"));
  add(
    "−",
    "Short-term losses from earlier years (up to 8 years)",
    num(row.bfStLossSetOff),
    ref("74"),
  );
  add(
    "−",
    "Long-term losses from earlier years (up to 8 years)",
    num(row.bfLtLossSetOff),
    ref("74"),
  );
  if (num(row.exemption) > 0) {
    add(
      "−",
      `Yearly exemption on long-term gains from shares and equity funds (up to ₹${exemptionLimit.toLocaleString("en-IN")})`,
      num(row.exemption),
      ref("112A"),
    );
  }
  add("=", `Taxable ${term} gain`, num(row.taxable));
  return lines;
}

/** Section 112A exemption for a financial year. */
export function exemptionLimitFor(fyStartYear: number): number {
  if (fyStartYear >= 2024) return 125_000;
  if (fyStartYear >= 2018) return 100_000;
  return 0;
}
