import { describe, expect, it } from "vitest";
import type { DraftActivity } from "../context/import-context";
import {
  balancesByAccount,
  findBalanceMismatches,
  idleStatementAccounts,
  withIdleStatementAccounts,
  parseStatementDate,
  rowsForStatementAccount,
  statementAccounts,
  statementBalancesFromRows,
  statementHoldingRows,
  statementsToSave,
} from "./statement-balances";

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

describe("statementBalancesFromRows", () => {
  it("reads the CDSL holdings rows only", () => {
    const rows = [
      [
        "31-08-2026",
        "HOLDING BALANCE",
        "GOLDBEES",
        "INF000000AA1",
        "1,700",
        "",
        "",
        "",
        "",
        "",
        "",
      ],
      ["12-08-2026", "BUY", "GOLDBEES", "INF000000AA1", "65", "", "", "", "", "", ""],
    ];
    expect(statementBalancesFromRows(rows)).toEqual([
      {
        isin: "INF000000AA1",
        name: "GOLDBEES",
        account: "",
        quantity: 1700,
        date: "2026-08-31",
      },
    ]);
  });

  it("adds up one fund held in two folios of the same account", () => {
    const row = (units: string, account: string) => [
      "31-10-2026",
      "HOLDING BALANCE",
      "MID CAP FUND",
      "INF000000CC1",
      units,
      "",
      "",
      account,
      "",
      "",
      "",
    ];
    const result = statementBalancesFromRows([
      row("100.1", "MF FOLIOS"),
      row("200.2", "MF FOLIOS"),
      row("100", "MF FOLIOS (JOINT: B)"),
    ]);
    expect(result.map((b) => [b.account, b.quantity])).toEqual([
      ["MF FOLIOS", 300.3],
      ["MF FOLIOS (JOINT: B)", 100],
    ]);
  });
});

describe("balancesByAccount", () => {
  const b = (account: string, isin: string, quantity: number) => ({
    isin,
    name: "",
    account,
    quantity,
    date: "2026-10-31",
  });
  const balances = [
    b("1208160000000001", "INE000000AA1", 30),
    b("1208180000000002", "INE000000AA1", 30),
    b("1208180000000002", "INE000000BB2", 5),
    b("MF FOLIOS", "INF000000CC1", 10),
  ];
  const row = (account: string) => ["", "", "", "", "", "", "", account];

  it("checks each statement account against the account its rows go to", () => {
    const groups = balancesByAccount({
      balances,
      drafts: [
        { rawRow: row("1208160000000001"), accountId: "zerodha" },
        { rawRow: row("MF FOLIOS"), accountId: "mf" },
        { rawRow: row("MF FOLIOS"), accountId: "mf" },
      ],
      accountColumn: 7,
      defaultAccountId: "zerodha",
    });
    // The second demat account has no rows in this import: not checked.
    expect([...groups.entries()]).toEqual([
      ["zerodha", [b("1208160000000001", "INE000000AA1", 30)]],
      ["mf", [b("MF FOLIOS", "INF000000CC1", 10)]],
    ]);
  });

  it("follows rows moved to another account in review", () => {
    const groups = balancesByAccount({
      balances: [balances[3]],
      drafts: [
        { rawRow: row("MF FOLIOS"), accountId: "joint" },
        { rawRow: row("MF FOLIOS"), accountId: "joint" },
        { rawRow: row("MF FOLIOS"), accountId: "mf" },
      ],
      accountColumn: 7,
      defaultAccountId: "zerodha",
    });
    expect([...groups.keys()]).toEqual(["joint"]);
  });

  it("adds up two statement accounts imported into one account", () => {
    const groups = balancesByAccount({
      balances,
      drafts: [
        { rawRow: row("1208160000000001"), accountId: "all" },
        { rawRow: row("1208180000000002"), accountId: "all" },
      ],
      accountColumn: 7,
      defaultAccountId: "all",
    });
    expect(groups.get("all")?.map((x) => [x.isin, x.quantity])).toEqual([
      ["INE000000AA1", 60],
      ["INE000000BB2", 5],
    ]);
  });

  it("counts a joint folio section with no rows this month in the fund account", () => {
    const groups = balancesByAccount({
      balances: [
        b("MF FOLIOS", "INF000000CC1", 10),
        b("MF FOLIOS (JOINT: SAMPLE HOLDER)", "INF000000CC1", 7.25),
        b("MF FOLIOS (JOINT: SAMPLE HOLDER)", "INF000000DD3", 3),
      ],
      drafts: [{ rawRow: row("MF FOLIOS"), accountId: "mf" }],
      accountColumn: 7,
      defaultAccountId: "zerodha",
    });
    expect(groups.get("mf")?.map((x) => [x.isin, x.quantity])).toEqual([
      ["INF000000CC1", 17.25],
      ["INF000000DD3", 3],
    ]);
  });

  it("keeps a joint folio section mapped to its own account there", () => {
    const groups = balancesByAccount({
      balances: [
        b("MF FOLIOS", "INF000000CC1", 10),
        b("MF FOLIOS (JOINT: SAMPLE HOLDER)", "INF000000CC1", 7.25),
      ],
      drafts: [{ rawRow: row("MF FOLIOS"), accountId: "mf" }],
      accountColumn: 7,
      defaultAccountId: "zerodha",
      accountMappings: { "MF FOLIOS (JOINT: SAMPLE HOLDER)": "mf-joint" },
    });
    expect(groups.get("mf")?.map((x) => [x.isin, x.quantity])).toEqual([["INF000000CC1", 10]]);
    expect(groups.get("mf-joint")?.map((x) => [x.isin, x.quantity])).toEqual([
      ["INF000000CC1", 7.25],
    ]);
  });

  it("checks a demat account with no rows against its mapped account", () => {
    const groups = balancesByAccount({
      balances,
      drafts: [{ rawRow: row("1208160000000001"), accountId: "zerodha" }],
      accountColumn: 7,
      defaultAccountId: "zerodha",
      accountMappings: { "1208180000000002": "upstox" },
    });
    expect(groups.get("upstox")?.map((x) => [x.isin, x.quantity])).toEqual([
      ["INE000000AA1", 30],
      ["INE000000BB2", 5],
    ]);
  });

  it("checks everything against the selected account without an account column", () => {
    const groups = balancesByAccount({
      balances: [balances[0]],
      drafts: [],
      accountColumn: -1,
      defaultAccountId: "picked",
    });
    expect([...groups.keys()]).toEqual(["picked"]);
  });
});

describe("holdings rows of a statement", () => {
  const row = (isin: string, units: string, account: string) => [
    "31-10-2026",
    "HOLDING BALANCE",
    "X",
    isin,
    units,
    "",
    "",
    account,
    "",
    "",
    "",
  ];
  const rows = [
    ["30-10-2026", "SELL", "X", "INE000000AA1", "130", "", "", "1208160000000001", "", "", ""],
    row("INE000000AA1", "0", "1208160000000001"),
    row("INE000000BB2", "155.000", "1208160000000001"),
    row("INE000000DD4", "90.000", "1208180000000002"),
    row("INF000000CC1", "10", "MF FOLIOS"),
  ];

  it("keeps positions held on the statement date", () => {
    expect(statementHoldingRows(rows).map((r) => r[3])).toEqual([
      "INE000000BB2",
      "INE000000DD4",
      "INF000000CC1",
    ]);
  });

  it("lists statement accounts and filters by one", () => {
    const holdings = statementHoldingRows(rows);
    expect(statementAccounts(holdings)).toEqual([
      "1208160000000001",
      "1208180000000002",
      "MF FOLIOS",
    ]);
    expect(rowsForStatementAccount(holdings, "MF FOLIOS").map((r) => r[3])).toEqual([
      "INF000000CC1",
    ]);
    expect(rowsForStatementAccount(holdings, "")).toHaveLength(3);
  });
});

describe("parseStatementDate", () => {
  it("reads day-first dates", () => {
    expect(parseStatementDate("05-08-2026")).toBe("2026-08-05");
    expect(parseStatementDate("5/8/26")).toBe("2026-08-05");
    expect(parseStatementDate("31-Aug-2026")).toBe("2026-08-31");
    expect(parseStatementDate("2026-08-31")).toBe("");
  });
});

describe("findBalanceMismatches", () => {
  const balance = (isin: string, quantity: number, name = "") => ({
    isin,
    name,
    account: "",
    quantity,
    date: "2026-08-31",
  });
  const check = (balances: ReturnType<typeof balance>[], holdings: [string, number][]) =>
    findBalanceMismatches({
      balances,
      holdings: holdings.map(([isin, quantity]) => ({ isin, quantity })),
      laterActivities: [],
      drafts: [],
    }).map((m) => m.isin);

  it("ignores a gap under one unit of a share or an ETF", () => {
    const balances = [
      balance("INE000A01020", 20),
      balance("INF000000AA1", 0.25, "EXAMPLE LIQUID BEES"),
    ];
    expect(check(balances, [["INE000A01020", 20.5]])).toEqual([]);
    expect(check(balances, [["INE000A01020", 21]])).toEqual(["INE000A01020"]);
  });

  it("compares fund units to the third decimal, also beside shares", () => {
    const balances = [
      balance("INE000A01020", 20),
      balance("INF000000CC1", 12.345, "EXAMPLE FLEXI CAP FUND"),
    ];
    expect(
      check(balances, [
        ["INE000A01020", 20],
        ["INF000000CC1", 12.5],
      ]),
    ).toEqual(["INF000000CC1"]);
  });

  const balances = [
    { isin: "INE000000AA1", name: "EMS", account: "", quantity: 60, date: "2026-08-31" },
    { isin: "INE000000BB2", name: "XYZ", account: "", quantity: 10, date: "2026-08-31" },
  ];

  it("counts a share's ISINs from before and after a split together", () => {
    const result = findBalanceMismatches({
      balances: [
        { isin: "INE000X01020", name: "ACME", account: "", quantity: 10, date: "2026-08-31" },
      ],
      holdings: [],
      laterActivities: [],
      drafts: [
        draft({ isin: "INE000X01012", quantity: "2" }),
        draft({ isin: "INE000X01020", quantity: "8" }),
      ],
    });
    expect(result).toEqual([]);
  });

  it("counts holdings, later trades and the rows this import adds", () => {
    const result = findBalanceMismatches({
      balances,
      // 70 held today, 20 bought after the statement date.
      holdings: [{ assetId: "ems", isin: "INE000000AA1", quantity: 70 }],
      laterActivities: [{ assetId: "ems", activityType: "BUY", quantity: "20" }],
      drafts: [
        // Matched to a broker trade: not imported, not counted.
        draft({ isin: "INE000000AA1", quantity: "50", status: "duplicate" }),
        draft({ isin: "INE000000AA1", quantity: "10", activityType: "TRANSFER_IN" }),
        draft({ isin: "INE000000BB2", quantity: "4", status: "skipped" }),
      ],
    });
    expect(result).toEqual([{ isin: "INE000000BB2", name: "XYZ", statement: 10, account: 0 }]);
  });

  it("counts a duplicate the user chose to import anyway", () => {
    const result = findBalanceMismatches({
      balances: [balances[1]],
      holdings: [],
      laterActivities: [],
      drafts: [
        draft({ isin: "INE000000BB2", quantity: "10", status: "duplicate", forceImport: true }),
      ],
    });
    expect(result).toEqual([]);
  });

  it("counts both rows of a conversion (an ISIN change)", () => {
    const result = findBalanceMismatches({
      balances: [
        { isin: "INE000000CC1", name: "OLD", account: "", quantity: 0, date: "2026-08-31" },
        { isin: "INE000000CC9", name: "NEW", account: "", quantity: 50, date: "2026-08-31" },
      ],
      holdings: [],
      laterActivities: [],
      drafts: [
        draft({ isin: "INE000000CC1", quantity: "10", activityType: "BUY" }),
        draft({
          isin: "INE000000CC1",
          quantity: "10",
          activityType: "ADJUSTMENT",
          subtype: "CONVERSION_OUT",
        }),
        draft({
          isin: "INE000000CC9",
          quantity: "50",
          activityType: "ADJUSTMENT",
          subtype: "CONVERSION_IN",
        }),
      ],
    });
    expect(result).toEqual([]);
  });
});

describe("statementsToSave", () => {
  const row = (account: string) => ["", "", "", "", "", "", "", account];
  it("keeps one dated entry per account, quantities as text", () => {
    const saved = statementsToSave({
      balances: [
        {
          isin: "INE000000AA1",
          name: "Example A",
          account: "BO-1",
          quantity: 29,
          date: "2026-11-30",
        },
        {
          isin: "INE000000BB2",
          name: "Example B",
          account: "BO-1",
          quantity: 0,
          date: "2026-11-30",
        },
        { isin: "INE000000AA1", name: "Example A", account: "BO-2", quantity: 1.5, date: "" },
      ],
      drafts: [
        { rawRow: row("BO-1"), accountId: "broker-a" },
        { rawRow: row("BO-2"), accountId: "broker-b" },
      ],
      accountColumn: 7,
      defaultAccountId: "broker-a",
    });
    expect(saved).toEqual([
      {
        accountId: "broker-a",
        statementDate: "2026-11-30",
        balances: [
          { isin: "INE000000AA1", name: "Example A", quantity: "29" },
          { isin: "INE000000BB2", name: "Example B", quantity: "0" },
        ],
      },
    ]);
  });
});

describe("idleStatementAccounts", () => {
  const balance = (account: string, isin = "INE000Q01017") => ({
    isin,
    name: "QA Ltd",
    account,
    quantity: 7,
    date: "2026-08-31",
  });

  it("lists demat accounts that hold shares but have no rows, once each", () => {
    const balances = [
      balance("1200000000000017"),
      balance("1200000000000025"),
      balance("1200000000000025", "INE000R01015"),
      balance("MF FOLIOS"),
      balance("MF FOLIOS (JOINT: QA)"),
    ];
    expect(idleStatementAccounts(balances, ["1200000000000017 "])).toEqual(["1200000000000025"]);
    expect(idleStatementAccounts(balances, [])).toEqual(["1200000000000017", "1200000000000025"]);
  });

  it("adds them to the row accounts for matching", () => {
    expect(withIdleStatementAccounts(["1200000000000017"], [balance("1200000000000025")])).toEqual([
      "1200000000000017",
      "1200000000000025",
    ]);
  });
});
