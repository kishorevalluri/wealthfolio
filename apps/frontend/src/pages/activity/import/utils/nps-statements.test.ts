import { describe, expect, it } from "vitest";
import type { DraftActivity } from "../context/import-context";
import type { ParsedPdfResult } from "@/lib/types";
import { combineContractNotes, NotAllContractNotesError } from "./contract-notes";
import { isNpsOpeningDraft, NPS_OPENING_COMMENT, NPS_OPENING_SKIP_REASON } from "./draft-utils";
import { gmailStatementType, guessGmailBroker } from "./gmail-contract-notes";
import { isNpsStatementCsv, isStatementFile, markStatementFile } from "./import-flow-utils";
import { npsOpeningShortfalls } from "./nps-openings";
import {
  findBalanceMismatches,
  statementBalancesFromRows,
  statementsToSave,
} from "./statement-balances";

// Made-up NPS data in the CDSL row layout the NPS statement reader writes.
const SCHEME = "SAMPLE PENSION FUND SCHEME E - TIER I";
const OTHER = "SAMPLE PENSION FUND SCHEME - CENTRAL GOVT";

function row(date: string, label: string, scheme: string, units: string, comment = "") {
  return [date, label, scheme, "", units, "10", "100", "NPS PRAN", "", "", comment];
}

function draft(overrides: Partial<DraftActivity>): DraftActivity {
  return {
    rowIndex: 0,
    rawRow: [],
    activityDate: "2026-08-10T00:00:00.000Z",
    activityType: "BUY",
    currency: "INR",
    accountId: "acc",
    status: "valid",
    errors: {},
    warnings: {},
    isEdited: false,
    ...overrides,
  };
}

function statement(rows: string[][]): { fileName: string; result: ParsedPdfResult } {
  return {
    fileName: "nps.pdf",
    result: {
      statementType: "NPS_STATEMENT",
      recommendedTemplateId: "system_cdsl_cas",
      parsed: {
        headers: ["Date", "Transaction Description"],
        rows,
        detectedConfig: {},
        errors: [],
        rowCount: rows.length,
      },
    } as ParsedPdfResult,
  };
}

describe("NPS closing balances", () => {
  it("are read and checked by scheme name, as NPS schemes have no ISIN", () => {
    const balances = statementBalancesFromRows([
      row("30-Nov-2026", "BUY", SCHEME, "5"),
      row("30-Nov-2026", "HOLDING BALANCE", SCHEME, "105.5"),
    ]);
    expect(balances).toEqual([
      { isin: "", name: SCHEME, account: "NPS PRAN", quantity: 105.5, date: "2026-11-30" },
    ]);

    const mismatches = findBalanceMismatches({
      balances,
      holdings: [{ assetId: "a1", symbol: SCHEME, name: SCHEME, quantity: 100.5 }],
      laterActivities: [],
      drafts: [draft({ symbol: SCHEME, quantity: "5" })],
    });
    expect(mismatches).toEqual([]);

    const short = findBalanceMismatches({
      balances,
      holdings: [{ assetId: "a1", symbol: SCHEME, name: SCHEME, quantity: 90 }],
      laterActivities: [],
      drafts: [draft({ symbol: SCHEME, quantity: "5" })],
    });
    expect(short).toEqual([{ isin: "", name: SCHEME, statement: 105.5, account: 95 }]);
  });

  it("are not kept for the Health Center, which matches by ISIN", () => {
    const saved = statementsToSave({
      balances: statementBalancesFromRows([row("30-Nov-2026", "HOLDING BALANCE", SCHEME, "1")]),
      drafts: [],
      accountColumn: -1,
      defaultAccountId: "acc",
    });
    expect(saved).toEqual([]);
  });
});

describe("combining NPS statements", () => {
  it("keeps every transaction and only the newest statement's closing balances", () => {
    const combined = combineContractNotes([
      statement([
        row("02-Nov-2026", "BUY", SCHEME, "5"),
        row("30-Nov-2026", "HOLDING BALANCE", SCHEME, "105"),
      ]),
      statement([
        row("02-Oct-2026", "BUY", SCHEME, "4"),
        row("31-Oct-2026", "HOLDING BALANCE", SCHEME, "100"),
        // Switched out in November, so not in the newer statement.
        row("31-Oct-2026", "HOLDING BALANCE", OTHER, "7"),
      ]),
    ]);
    expect(combined.parsed.rows.map((r) => [r[0], r[1], r[4]])).toEqual([
      ["02-Oct-2026", "BUY", "4"],
      ["02-Nov-2026", "BUY", "5"],
      ["30-Nov-2026", "HOLDING BALANCE", "105"],
    ]);
  });

  it("reads overlapping statements once", () => {
    // A yearly statement and a monthly one of the same period, worded
    // differently, plus the monthly one fetched twice.
    const monthly = () =>
      statement([
        row("03-Mar-2026", "BUY", SCHEME, "5", "By Contribution for February,2026"),
        row("03-Mar-2026", "BUY", SCHEME, "5", "By Contribution for February,2026"),
        row("31-Mar-2026", "HOLDING BALANCE", SCHEME, "110"),
      ]);
    const yearly = statement([
      row("03-Feb-2026", "BUY", SCHEME, "4", "By Contribution for January2026"),
      row("03-Mar-2026", "BUY", SCHEME, "5", "By Contribution for February2026"),
      row("31-Mar-2026", "HOLDING BALANCE", SCHEME, "110"),
    ]);
    const combined = combineContractNotes([monthly(), yearly, monthly()]);
    expect(combined.parsed.rows.map((r) => [r[0], r[1], r[4]])).toEqual([
      ["03-Feb-2026", "BUY", "4"],
      // Two contributions on one day in one statement stay two.
      ["03-Mar-2026", "BUY", "5"],
      ["03-Mar-2026", "BUY", "5"],
      ["31-Mar-2026", "HOLDING BALANCE", "110"],
    ]);
  });

  it("refuses to mix NPS statements with contract notes", () => {
    const note = statement([]);
    note.result.statementType = "CONTRACT_NOTE";
    note.fileName = "note.pdf";
    expect(() => combineContractNotes([statement([]), note])).toThrow(NotAllContractNotesError);
  });
});

describe("NPS opening balances", () => {
  const opening = (overrides: Partial<DraftActivity>) =>
    draft({
      rowIndex: 1,
      symbol: SCHEME,
      quantity: "100",
      comment: NPS_OPENING_COMMENT,
      status: "skipped",
      skipReason: NPS_OPENING_SKIP_REASON,
      rawRow: row("01-Apr-2013", "BUY", SCHEME, "100", NPS_OPENING_COMMENT),
      ...overrides,
    });

  it("are recognised by their comment", () => {
    expect(isNpsOpeningDraft(opening({}))).toBe(true);
    expect(isNpsOpeningDraft(draft({ comment: "By Contribution" }))).toBe(false);
  });

  it("are offered when the account doesn't hold the units", () => {
    expect(npsOpeningShortfalls({ drafts: [opening({})], holdings: [], activities: [] })).toEqual([
      { rowIndex: 1, scheme: SCHEME, date: "2013-04-01", statement: 100, account: 0 },
    ]);
  });

  it("are not needed when earlier rows of the import bring the units in", () => {
    const earlier = draft({
      rowIndex: 0,
      symbol: SCHEME,
      quantity: "100",
      rawRow: row("10-Mar-2013", "BUY", SCHEME, "100"),
    });
    expect(
      npsOpeningShortfalls({ drafts: [earlier, opening({})], holdings: [], activities: [] }),
    ).toEqual([]);
  });

  it("are not needed when the account already held the units that day", () => {
    expect(
      npsOpeningShortfalls({
        drafts: [opening({})],
        // 130 today, 30 of them bought after the statement began.
        holdings: [{ assetId: "a1", symbol: SCHEME, name: SCHEME, quantity: 130 }],
        activities: [
          { assetId: "a1", activityType: "BUY", date: "2013-06-01T00:00:00.000Z", quantity: "30" },
        ],
      }),
    ).toEqual([]);
  });

  it("only the earliest of a scheme is checked", () => {
    const later = opening({
      rowIndex: 2,
      quantity: "150",
      rawRow: row("01-Apr-2014", "BUY", SCHEME, "150", NPS_OPENING_COMMENT),
    });
    const result = npsOpeningShortfalls({
      drafts: [later, opening({})],
      holdings: [],
      activities: [],
    });
    expect(result.map((s) => s.rowIndex)).toEqual([1]);
  });
});

describe("NPS files and Gmail", () => {
  it("recognises the yearly statement CSV", async () => {
    const csv = new File(
      ["NPS Transaction Statement for Tier I Account\n\nPRAN,'999900001111\n"],
      "statement.csv",
    );
    const other = new File(["Date,Symbol\n2026-01-01,ABC\n"], "trades.csv");
    await expect(isNpsStatementCsv(csv)).resolves.toBe(true);
    await expect(isNpsStatementCsv(other)).resolves.toBe(false);
    expect(isStatementFile(csv)).toBe(false);
    markStatementFile(csv);
    expect(isStatementFile(csv)).toBe(true);
    expect(isStatementFile("statement.pdf")).toBe(true);
  });

  it("fetches NPS statements for an NPS account", () => {
    expect(guessGmailBroker("NPS - Tier I")).toBe("nps");
    expect(guessGmailBroker("Zerodha")).toBe("zerodha");
    expect(gmailStatementType("nps")).toBe("NPS_STATEMENT");
    expect(gmailStatementType("dhan")).toBe("CONTRACT_NOTE");
  });
});
