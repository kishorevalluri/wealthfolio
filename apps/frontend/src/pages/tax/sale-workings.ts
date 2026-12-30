// Plain-words workings for each capital gain on the tax page: which purchases
// a sale was matched with, why each part is short or long term, how its cost
// was set, which charges count, and the tax section behind every step.

import type { IndianCapitalGainCalculation, IndianSpeculativeTrade } from "@/lib/types";
import { sectionRef } from "./indian-income-tax";

const num = (value?: string | number | null): number => {
  const n = typeof value === "number" ? value : parseFloat(value ?? "");
  return Number.isFinite(n) ? n : 0;
};

/** Whole rupees without paise; otherwise always two decimals (₹1,684.50). */
export function formatInr(value: number): string {
  const whole = Math.abs(Math.round(value * 100)) % 100 === 0;
  return value.toLocaleString("en-IN", {
    style: "currency",
    currency: "INR",
    minimumFractionDigits: whole ? 0 : 2,
    maximumFractionDigits: whole ? 0 : 2,
  });
}

function formatUnits(value: number): string {
  return value.toLocaleString("en-IN", { maximumFractionDigits: 4 });
}

export function formatDate(value: string): string {
  const [y, m, d] = value.slice(0, 10).split("-").map(Number);
  return new Date(Date.UTC(y, m - 1, d)).toLocaleDateString("en-IN", {
    day: "numeric",
    month: "short",
    year: "numeric",
    timeZone: "UTC",
  });
}

function parseDay(value: string): { y: number; m: number; d: number } {
  const [y, m, d] = value.slice(0, 10).split("-").map(Number);
  return { y, m, d };
}

/** Whole calendar months from one date to another, as the holding-period rule counts them. */
export function monthsHeld(from: string, to: string): number {
  const a = parseDay(from);
  const b = parseDay(to);
  return (b.y - a.y) * 12 + (b.m - a.m) - (b.d < a.d ? 1 : 0);
}

function daysHeld(from: string, to: string): number {
  const a = parseDay(from);
  const b = parseDay(to);
  return Math.round((Date.UTC(b.y, b.m - 1, b.d) - Date.UTC(a.y, a.m - 1, a.d)) / 86_400_000);
}

function describeMonths(months: number): string {
  const years = Math.floor(months / 12);
  const rest = months % 12;
  const parts: string[] = [];
  if (years > 0) parts.push(`${years} ${years === 1 ? "year" : "years"}`);
  if (rest > 0 || years === 0) parts.push(`${rest} ${rest === 1 ? "month" : "months"}`);
  return parts.join(" ");
}

/** A demerger's share of cost and value, as "25%" or "33.33%". */
function sharePercent(share: number): string {
  return `${(share * 100).toLocaleString("en-IN", { maximumFractionDigits: 2 })}%`;
}

function percent(rate: number): string {
  return `${(rate * 100).toLocaleString("en-IN", { maximumFractionDigits: 1 })}%`;
}

function assetKind(calc: IndianCapitalGainCalculation): string {
  switch (calc.classification) {
    case "equity_listed":
      return "listed shares";
    case "equity_mf":
      return "equity funds";
    case "reit_invit":
      return "REIT and InvIT units";
    case "debt_mf":
      return "debt funds";
    case "non_equity_etf":
      return "gold and international ETFs";
    case "non_equity_fund":
      return "gold and international funds";
    case "unlisted_debenture_post_2024":
      return "unlisted bonds";
    case "gold_sgb":
      return "gold and gold bonds";
    default:
      return "this kind of asset";
  }
}

/**
 * What kind of gain a row is, its rate and its section, in one line:
 * "Long-term on shares and equity funds, 12.5%, Sec 112A".
 */
export function gainTypeLabel(calc: IndianCapitalGainCalculation, fyStartYear: number): string {
  const rate = num(calc.applicableTaxRate);
  const ref = (s: string) => sectionRef(s, fyStartYear);
  switch (calc.taxSection) {
    case "sec111a":
      return `Short-term on shares and equity funds, ${percent(rate)}, ${ref("111A")}`;
    case "sec112a":
      return `Long-term on shares and equity funds, ${percent(rate)}, ${ref("112A")}`;
    case "sec112":
      return `Long-term on other assets, ${percent(rate)}, ${ref("112")}`;
    case "sec50aa":
      return `Short-term by rule, slab rate, ${ref("50AA")}`;
    case "sec10_38":
      return `Long-term, exempt, ${ref("10(38)")}`;
    case "slab_stcg":
    default:
      return `Short-term, slab rate, ${ref("2(42A)")}`;
  }
}

/** One sale (one sell order) and the purchases it was matched with. */
export interface SaleGroup {
  key: string;
  assetId: string;
  assetName: string;
  assetSymbol?: string;
  isin?: string;
  accountId?: string;
  saleDate: string;
  quantity: number;
  saleValue: number;
  costForTax: number;
  charges: number;
  gain: number;
  /** Units of this asset bought and sold that day (intraday, left out of these rows). */
  intradayUnits: number;
  lots: IndianCapitalGainCalculation[];
}

/**
 * Groups lot rows into sales, keeping the order the rows came in.
 * `speculativeTrades` are the year's intraday trades, so a sale can say how
 * many of its units went there.
 */
export function groupSales(
  calculations: IndianCapitalGainCalculation[],
  speculativeTrades: IndianSpeculativeTrade[] = [],
): SaleGroup[] {
  const intraday = new Map<string, number>();
  for (const t of speculativeTrades) {
    const k = `${t.assetId}|${t.date.slice(0, 10)}`;
    intraday.set(k, (intraday.get(k) ?? 0) + num(t.quantity));
  }
  const groups = new Map<string, SaleGroup>();
  for (const calc of calculations) {
    const key = calc.workings?.saleActivityId || calc.disposalId;
    let group = groups.get(key);
    if (!group) {
      group = {
        key,
        assetId: calc.assetId,
        assetName: calc.assetName || calc.assetSymbol || calc.assetId,
        assetSymbol: calc.assetSymbol,
        isin: calc.isin,
        accountId: calc.workings?.accountId,
        saleDate: calc.disposalDate,
        quantity: 0,
        saleValue: 0,
        costForTax: 0,
        charges: 0,
        gain: 0,
        intradayUnits: intraday.get(`${calc.assetId}|${calc.disposalDate.slice(0, 10)}`) ?? 0,
        lots: [],
      };
      groups.set(key, group);
    }
    group.quantity += num(calc.quantity);
    group.saleValue += num(calc.proceeds);
    group.costForTax += num(calc.deemedCost);
    group.charges += num(calc.transferExpenses);
    group.gain += num(calc.grossGain);
    group.lots.push(calc);
  }
  for (const group of groups.values()) {
    group.lots.sort((a, b) => a.acquisitionDate.localeCompare(b.acquisitionDate));
  }
  return [...groups.values()];
}

/** A step of the workings: a heading, its lines, and the section it rests on. */
export interface WorkingsStep {
  title: string;
  lines: string[];
  section?: string;
}

function matchingStep(group: SaleGroup, fyStartYear: number): WorkingsStep {
  const method = group.lots[0]?.workings?.costBasisMethod?.toUpperCase() || "FIFO";
  const lines: string[] = [];
  if (method === "FIFO_SAME_DAY") {
    lines.push(
      "Shares bought on the same day are matched first (the exchange nets them), then the oldest purchases.",
    );
    if (group.intradayUnits > 0) {
      lines.push(
        `${formatUnits(group.intradayUnits)} units were bought and sold the same day. That is intraday trading, taxed as speculative business income, so those units are in the Intraday card and not here.`,
      );
    }
  } else if (method === "FIFO") {
    lines.push("The oldest purchases are matched first (first in, first out).");
  } else {
    lines.push(
      `This account matches sales by ${method.replace(/_/g, " ").toLowerCase()}. Indian rules expect the oldest purchases to be sold first (first in, first out) for shares and units held in demat, so change the account's cost basis to FIFO.`,
    );
  }
  for (const lot of group.lots) {
    const qty = num(lot.quantity);
    const paid = num(lot.actualCost);
    const perUnit = qty > 0 ? paid / qty : 0;
    lines.push(
      `${formatUnits(qty)} bought on ${formatDate(lot.acquisitionDate)} for ${formatInr(paid)} (${formatInr(perUnit)} each, brokerage included).`,
    );
  }
  return {
    title:
      group.lots.length === 1
        ? "Which purchase was sold"
        : `Which purchases were sold (${group.lots.length})`,
    lines,
    section: sectionRef("45(2A)", fyStartYear),
  };
}

function lotHeading(lot: IndianCapitalGainCalculation, many: boolean): string {
  return many
    ? `Units bought ${formatDate(lot.acquisitionDate)} (${formatUnits(num(lot.quantity))})`
    : "";
}

function holdingLine(lot: IndianCapitalGainCalculation, fyStartYear: number): WorkingsStep {
  const months = monthsHeld(lot.acquisitionDate, lot.disposalDate);
  const days = daysHeld(lot.acquisitionDate, lot.disposalDate);
  const held = `Held ${describeMonths(months)} (${days.toLocaleString("en-IN")} days).`;
  if (lot.taxSection === "sec50aa") {
    const why =
      lot.classification === "unlisted_debenture_post_2024"
        ? "Unlisted bonds sold from 23 Jul 2024 are always short-term."
        : lot.classification === "debt_mf"
          ? "Debt fund units bought on or after 1 Apr 2023 are always short-term, however long they are held."
          : "Gold, international and other non-equity fund units bought on or after 1 Apr 2023 and sold before 1 Apr 2025 are always short-term.";
    return {
      title: "Short or long term",
      lines: [held, why],
      section: sectionRef("50AA", fyStartYear),
    };
  }
  const limit = lot.workings?.longTermAfterMonths;
  const isLong = lot.holdingPeriod === "long_term";
  const rule = limit
    ? `${assetKind(lot)[0].toUpperCase()}${assetKind(lot).slice(1)} are long-term when held for more than ${limit} months, so this is ${isLong ? "long-term" : "short-term"}.`
    : `This is ${isLong ? "long-term" : "short-term"}.`;
  const w = lot.workings;
  const demerged =
    w?.demergerShare != null && w.demergerReceived && w.fmvSourceAssetName
      ? [
          `Counted from when you bought ${w.fmvSourceAssetName}: shares received in a demerger keep the purchase date of the shares they came from.`,
        ]
      : [];
  return {
    title: "Short or long term",
    lines: [held, ...demerged, rule],
    section: sectionRef("2(42A)", fyStartYear),
  };
}

function costLine(lot: IndianCapitalGainCalculation, fyStartYear: number): WorkingsStep {
  const w = lot.workings;
  const qty = num(lot.quantity);
  const paid = num(lot.actualCost);
  const used = num(lot.deemedCost);
  const purchaseStt = num(w?.purchaseStt);
  const sttNote =
    purchaseStt > 0
      ? [`STT of ${formatInr(purchaseStt)} paid when buying is not part of the cost.`]
      : [];
  const fmv = num(lot.fmvPerUnit2018);
  const fmvTotal = fmv * qty;
  const demergerShare = w?.demergerShare != null ? num(w.demergerShare) : null;
  const demergerSections = `${sectionRef("49(2C)", fyStartYear)}, ${sectionRef("49(2D)", fyStartYear)}`;
  const fromMerger =
    demergerShare != null
      ? [
          w?.fmvSourceAssetName && w.demergerReceived
            ? `These shares came from ${w.fmvSourceAssetName} in a demerger. ${sharePercent(demergerShare)} of its cost and of its 31 Jan 2018 value moved to them (${demergerSections}).`
            : w?.fmvSourceAssetName
              ? `These units came from ${w.fmvSourceAssetName}, which kept ${sharePercent(demergerShare)} of its cost and of its 31 Jan 2018 value after a demerger (${demergerSections}). That share of its value is used and its cost carries over (${sectionRef("49(2)", fyStartYear)}).`
              : `After a demerger these shares kept ${sharePercent(demergerShare)} of their cost and of their 31 Jan 2018 value; the rest moved to the new company's shares (${demergerSections}).`,
        ]
      : w?.fmvSourceAssetName
        ? [
            `These units came from ${w.fmvSourceAssetName} in a merger, so its 31 Jan 2018 value is used and the old cost carries over (${sectionRef("49(2)", fyStartYear)}).`,
          ]
        : [];
  const grandfather = sectionRef("55(2)(ac)", fyStartYear);
  switch (w?.costRule) {
    case "grandfathered":
      return {
        title: "Cost for tax",
        lines: [
          `Bought on or before 31 Jan 2018, so the cost is the higher of what you paid (${formatInr(paid)}) and the 31 Jan 2018 value (${formatUnits(qty)} × ${formatInr(fmv)} = ${formatInr(fmvTotal)}), with that value capped at the sale value (${formatInr(num(lot.proceeds))}).`,
          `Cost used: ${formatInr(used)}.`,
          ...fromMerger,
          ...sttNote,
        ],
        section: grandfather,
      };
    case "grandfathering_actual_higher":
      return {
        title: "Cost for tax",
        lines: [
          `Bought on or before 31 Jan 2018, so the 31 Jan 2018 value (${formatUnits(qty)} × ${formatInr(fmv)}, capped at the sale value: ${formatInr(Math.min(fmvTotal, num(lot.proceeds)))}) is compared with what you paid. What you paid is higher, so the cost is ${formatInr(used)}.`,
          ...fromMerger,
          ...sttNote,
        ],
        section: grandfather,
      };
    case "grandfathering_no_value":
      return {
        title: "Cost for tax",
        lines: [
          w.fmvSourceAssetName && demergerShare != null
            ? `Bought on or before 31 Jan 2018 as ${w.fmvSourceAssetName}, ${w.demergerReceived ? "which demerged these shares" : "which kept part of its value after a demerger"}. No 31 Jan 2018 value is set for ${w.fmvSourceAssetName}, so the price paid (${formatInr(paid)}) is used. Setting that value on ${w.fmvSourceAssetName}'s page can lower this gain: ${sharePercent(demergerShare)} of it counts here.`
            : w.fmvSourceAssetName
              ? `Bought on or before 31 Jan 2018 as ${w.fmvSourceAssetName}, which merged into this asset. No 31 Jan 2018 value is set for ${w.fmvSourceAssetName}, so the price paid (${formatInr(paid)}) is used. Setting that value on ${w.fmvSourceAssetName}'s page can lower this gain.`
              : `Bought on or before 31 Jan 2018, but no 31 Jan 2018 value is set, so the price paid (${formatInr(paid)}) is used. Setting that value on the asset's page can lower this gain.`,
          ...sttNote,
        ],
        section: grandfather,
      };
    case "indexed":
      return {
        title: "Cost for tax",
        lines: [
          `Cost raised for inflation: ${formatInr(paid)} × ${num(w.ciiSale)} ÷ ${num(w.ciiPurchase)} (Cost Inflation Index of the sale year and the purchase year) = ${formatInr(used)}.`,
          ...sttNote,
        ],
        section: `${sectionRef("48", fyStartYear)}, second proviso`,
      };
    case "no_indexation_ten_percent":
      return {
        title: "Cost for tax",
        lines: [
          `Cost: ${formatInr(paid)}. Tax at 10% on the gain without inflation indexing was lower than 20% with it, so the 10% route is used.`,
          ...sttNote,
        ],
        section: `${sectionRef("112", fyStartYear)}(1), proviso`,
      };
    case "buyback_deemed_dividend":
      return {
        title: "Cost for tax",
        lines: [
          `This was a buyback between 1 Oct 2024 and 31 Mar 2026. The money received is taxed as a dividend under Other sources, so the sale value here is nil and the cost (${formatInr(used)}) is a capital loss.`,
        ],
        section: sectionRef("2(22)(f)", fyStartYear),
      };
    default:
      return {
        title: "Cost for tax",
        lines: [`Cost: ${formatInr(used)}, what you paid including brokerage.`, ...sttNote],
        section: sectionRef("48", fyStartYear),
      };
  }
}

function chargesLine(lot: IndianCapitalGainCalculation, fyStartYear: number): WorkingsStep | null {
  const charges = num(lot.transferExpenses);
  const saleStt = num(lot.workings?.saleStt);
  if (charges <= 0 && saleStt <= 0) return null;
  const lines: string[] = [];
  if (charges > 0) {
    lines.push(
      `Brokerage, exchange and SEBI charges and GST on the sale: ${formatInr(charges)}, deducted.`,
    );
  }
  if (saleStt > 0) {
    lines.push(`STT on the sale (${formatInr(saleStt)}) is not allowed as a deduction.`);
  }
  return { title: "Selling charges", lines, section: sectionRef("48", fyStartYear) };
}

function gainLine(lot: IndianCapitalGainCalculation, fyStartYear: number): WorkingsStep {
  const sale = num(lot.proceeds);
  const cost = num(lot.deemedCost);
  const charges = num(lot.transferExpenses);
  const gain = num(lot.grossGain);
  const word = gain < 0 ? "Loss" : "Gain";
  const formula =
    charges > 0
      ? `${word} = sale value ${formatInr(sale)} − cost ${formatInr(cost)} − charges ${formatInr(charges)} = ${formatInr(gain)}.`
      : `${word} = sale value ${formatInr(sale)} − cost ${formatInr(cost)} = ${formatInr(gain)}.`;
  const lines = [formula, `Type: ${gainTypeLabel(lot, fyStartYear)}.`];
  const rate = num(lot.applicableTaxRate);
  if (lot.taxSection === "sec10_38") {
    lines.push("Long-term gains on listed shares sold before 1 Apr 2018 were exempt.");
  } else if (gain < 0) {
    lines.push(
      lot.holdingPeriod === "long_term"
        ? "A long-term loss can only be set off against long-term gains; what is left is carried forward for 8 years."
        : "A short-term loss can be set off against short-term or long-term gains; what is left is carried forward for 8 years.",
    );
  } else if (rate > 0) {
    lines.push(
      `On its own this part would be taxed ${formatInr(gain * rate)} at ${percent(rate)}, before losses are set off${lot.taxSection === "sec112a" ? " and the yearly exemption" : ""}. The year's totals are further up this page.`,
    );
  } else {
    lines.push("Added to your other income and taxed at your slab rate.");
  }
  const section =
    gain < 0
      ? `${sectionRef("70", fyStartYear)}, ${sectionRef("74", fyStartYear)}`
      : sectionRef("48", fyStartYear);
  return { title: gain < 0 ? "Loss" : "Gain", lines, section };
}

/** A block of steps: the sale as a whole, or one purchase within it. */
export interface WorkingsBlock {
  heading: string;
  steps: WorkingsStep[];
}

/** Every step behind one sale, in order. */
export function buildSaleWorkings(
  group: SaleGroup,
  fyStartYear: number,
  accountName?: string,
): WorkingsBlock[] {
  const units = formatUnits(group.quantity);
  const perUnit = group.quantity > 0 ? group.saleValue / group.quantity : 0;
  const where = accountName ? ` in ${accountName}` : "";
  const isBuyback = group.lots.some((l) => l.workings?.costRule === "buyback_deemed_dividend");
  const soldLine = isBuyback
    ? `You sold ${units} units of ${group.assetName}${where} in a buyback on ${formatDate(group.saleDate)}.`
    : `You sold ${units} units of ${group.assetName}${where} on ${formatDate(group.saleDate)} for ${formatInr(group.saleValue)} (${formatInr(perUnit)} each).`;
  const head: WorkingsBlock = {
    heading: "",
    steps: [
      {
        title: "What was sold",
        lines: [soldLine],
        section: sectionRef("45", fyStartYear),
      },
      matchingStep(group, fyStartYear),
    ],
  };
  const many = group.lots.length > 1;
  const blocks = group.lots.map((lot) => ({
    heading: lotHeading(lot, many),
    steps: [
      holdingLine(lot, fyStartYear),
      costLine(lot, fyStartYear),
      chargesLine(lot, fyStartYear),
      gainLine(lot, fyStartYear),
    ].filter((s): s is WorkingsStep => s !== null),
  }));
  return [head, ...blocks];
}
