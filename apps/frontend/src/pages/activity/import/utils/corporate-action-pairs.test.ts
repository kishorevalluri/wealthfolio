import { describe, expect, it } from "vitest";
import { ACTIVITY_SUBTYPES, ActivityType, ImportFormat } from "@/lib/constants";
import { createDraftActivities, draftToActivityImport } from "./draft-utils";

// Columns as the CDSL e-CAS parser writes them (synthetic data only).
const headers = [
  "Date",
  "Transaction Description",
  "Security Description",
  "ISIN",
  "Quantity",
  "Rate",
  "Amount",
  "BO ID",
];

const mapping = {
  fieldMappings: {
    [ImportFormat.DATE]: "Date",
    [ImportFormat.ACTIVITY_TYPE]: "Transaction Description",
    [ImportFormat.SYMBOL]: "Security Description",
    [ImportFormat.ISIN]: "ISIN",
    [ImportFormat.QUANTITY]: "Quantity",
    [ImportFormat.UNIT_PRICE]: "Rate",
    [ImportFormat.AMOUNT]: "Amount",
    [ImportFormat.ACCOUNT]: "BO ID",
  },
  activityMappings: {
    [ActivityType.BUY]: ["BUY"],
    [ActivityType.SELL]: ["SELL"],
  } as Record<string, string[]>,
  symbolMappings: {},
  accountMappings: { "1200000000000001": "acc-1", "1200000000000002": "acc-2" },
};

const parseConfig = {
  dateFormat: "DD-MM-YYYY",
  decimalSeparator: ".",
  thousandsSeparator: ",",
  defaultCurrency: "INR",
};

const row = (date: string, label: string, name: string, isin: string, qty: string, bo = "1") => [
  date,
  label,
  name,
  isin,
  qty,
  "",
  "",
  `120000000000000${bo}`,
];

function draftsFor(rows: string[][], activityMappings = mapping.activityMappings) {
  return createDraftActivities(
    rows,
    headers,
    { ...mapping, activityMappings },
    parseConfig,
    "acc-1",
    new Set(["acc-1", "acc-2"]),
  );
}

describe("CDSL corporate actions with an ISIN change", () => {
  it("turns a split's old-ISIN debit and new-ISIN credit into one conversion", () => {
    const drafts = draftsFor([
      row("10-03-2026", "BUY", "EXAMPLE STEEL LTD", "INE000A01011", "10"),
      row("22-08-2026", "CORPORATE ACTION DEBIT", "EXAMPLE STEEL LTD", "INE000A01011", "10"),
      row("22-08-2026", "CORPORATE ACTION CREDIT", "EXAMPLE STEEL LTD", "INE000A01029", "50"),
    ]);
    const [, leaving, arriving] = drafts;
    expect(leaving.activityType).toBe(ActivityType.ADJUSTMENT);
    expect(leaving.subtype).toBe(ACTIVITY_SUBTYPES.CONVERSION_OUT);
    expect(arriving.activityType).toBe(ActivityType.ADJUSTMENT);
    expect(arriving.subtype).toBe(ACTIVITY_SUBTYPES.CONVERSION_IN);
    expect(leaving.sourceGroupId).toBeTruthy();
    expect(arriving.sourceGroupId).toBe(leaving.sourceGroupId);
    expect([leaving.quantity, arriving.quantity]).toEqual(["10", "50"]);
    expect(leaving.status).not.toBe("error");
    expect(arriving.status).not.toBe("error");
    // The group reaches the backend, which writes the pair.
    expect(draftToActivityImport(arriving).sourceGroupId).toBe(leaving.sourceGroupId);
    // The same statement imported again gives the same group (duplicate check).
    const again = draftsFor([
      row("22-08-2026", "CORPORATE ACTION DEBIT", "EXAMPLE STEEL LTD", "INE000A01011", "10"),
      row("22-08-2026", "CORPORATE ACTION CREDIT", "EXAMPLE STEEL LTD", "INE000A01029", "50"),
    ]);
    expect(again[0].sourceGroupId).toBe(leaving.sourceGroupId);
  });

  it("pairs a merger into another company when it is the only one that day", () => {
    const drafts = draftsFor([
      row("01-07-2026", "CORPORATE ACTION DEBIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
      row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE HOLDINGS LTD", "INE000C01013", "42"),
    ]);
    expect(drafts.map((d) => d.subtype)).toEqual([
      ACTIVITY_SUBTYPES.CONVERSION_OUT,
      ACTIVITY_SUBTYPES.CONVERSION_IN,
    ]);
  });

  it("matches by issuer when several companies change ISIN the same day", () => {
    const drafts = draftsFor([
      row("05-09-2026", "CORPORATE ACTION DEBIT", "ALPHA LTD", "INE000D01019", "5"),
      row("05-09-2026", "CORPORATE ACTION DEBIT", "BETA LTD", "INE000E01016", "8"),
      row("05-09-2026", "CORPORATE ACTION CREDIT", "BETA LTD", "INE000E01024", "80"),
      row("05-09-2026", "CORPORATE ACTION CREDIT", "ALPHA LTD", "INE000D01027", "25"),
    ]);
    expect(drafts[0].sourceGroupId).toBe(drafts[3].sourceGroupId);
    expect(drafts[1].sourceGroupId).toBe(drafts[2].sourceGroupId);
    expect(drafts[0].sourceGroupId).not.toBe(drafts[1].sourceGroupId);
  });

  it("leaves bonuses, other days and other accounts alone", () => {
    const bonus = draftsFor([
      row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
    ]);
    expect(bonus[0].activityType).toBeFalsy();
    expect(bonus[0].sourceGroupId).toBeUndefined();

    const apart = draftsFor([
      row("01-07-2026", "CORPORATE ACTION DEBIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
      row("02-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE BANK LTD", "INE000B01023", "100"),
      row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE BANK LTD", "INE000B01023", "100", "2"),
    ]);
    expect(apart.every((d) => d.sourceGroupId === undefined)).toBe(true);
  });

  it("pairs legs the user mapped to a type, and keeps that type for an unpaired leg", () => {
    const mappings = {
      ...mapping.activityMappings,
      [ActivityType.TRANSFER_IN]: ["CORPORATE ACTION CREDIT"],
    };
    const paired = draftsFor(
      [
        row("01-07-2026", "CORPORATE ACTION DEBIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
        row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE BANK LTD", "INE000B01023", "100"),
      ],
      mappings,
    );
    expect(paired.map((d) => d.subtype)).toEqual([
      ACTIVITY_SUBTYPES.CONVERSION_OUT,
      ACTIVITY_SUBTYPES.CONVERSION_IN,
    ]);
    const alone = draftsFor(
      [row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE BANK LTD", "INE000B01023", "100")],
      mappings,
    );
    expect(alone[0].activityType).toBe(ActivityType.TRANSFER_IN);
    expect(alone[0].sourceGroupId).toBeUndefined();
  });

  it("keeps mapped rows of different companies out of the one-debit-one-credit guess", () => {
    const drafts = draftsFor(
      [
        row("01-07-2026", "CORPORATE ACTION DEBIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
        row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE HOLDINGS LTD", "INE000C01013", "42"),
      ],
      { ...mapping.activityMappings, [ActivityType.SELL]: ["SELL", "CORPORATE ACTION DEBIT"] },
    );
    expect(drafts[0].activityType).toBe(ActivityType.SELL);
    expect(drafts.every((d) => d.sourceGroupId === undefined)).toBe(true);
  });

  it("does not guess for a demerger that credits two companies", () => {
    const drafts = draftsFor([
      row("15-10-2026", "CORPORATE ACTION DEBIT", "PARENT LTD", "INE000F01010", "20"),
      row("15-10-2026", "CORPORATE ACTION CREDIT", "PARENT LTD", "INE000F01028", "20"),
      row("15-10-2026", "CORPORATE ACTION CREDIT", "SPUNOFF LTD", "INE000G01018", "20"),
    ]);
    // The parent's old and new ISIN pair; the resulting company's credit is
    // left for the user, since the cost split needs the company's ratio.
    expect(drafts[0].sourceGroupId).toBe(drafts[1].sourceGroupId);
    expect(drafts[2].sourceGroupId).toBeUndefined();
  });

  it("does not pair a debit and credit of the same ISIN", () => {
    // A same-ISIN debit and credit on one day (e.g. a re-credit after a
    // reversal) is not an ISIN change.
    const drafts = draftsFor([
      row("01-07-2026", "CORPORATE ACTION DEBIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
      row("01-07-2026", "CORPORATE ACTION CREDIT", "EXAMPLE BANK LTD", "INE000B01015", "100"),
    ]);
    expect(drafts.every((d) => d.sourceGroupId === undefined)).toBe(true);
  });
});

describe("CDSL bonus credits", () => {
  const withParticulars = [...headers, "Particulars"];
  const bonusMapping = {
    ...mapping,
    fieldMappings: { ...mapping.fieldMappings, [ImportFormat.COMMENT]: "Particulars" },
  };
  const drafts = (rows: string[][]) =>
    createDraftActivities(
      rows,
      withParticulars,
      bonusMapping,
      parseConfig,
      "acc-1",
      new Set(["acc-1", "acc-2"]),
    );

  it("imports a bonus credit as a buy at a price of 0", () => {
    const [, bonus] = drafts([
      [...row("10-03-2026", "BUY", "EXAMPLE STEEL LTD", "INE000A01011", "17"), "Buy"],
      [
        ...row("27-11-2026", "CORPORATE ACTION CREDIT", "EXAMPLE STEEL LTD", "INE000A01011", "17"),
        "CA-Bonus00123456 Cr CurrentBalance",
      ],
    ]);
    expect(bonus.activityType).toBe(ActivityType.BUY);
    expect(bonus.unitPrice).toBe("0");
    expect(bonus.status).not.toBe("error");
    expect(draftToActivityImport(bonus).amount).toBe("0");
  });

  it("sends each row's ISIN with the import so the asset keeps it", () => {
    const [buy] = drafts([
      [...row("10-03-2026", "BUY", "EXAMPLE STEEL LTD", "INE000A01011", "17"), "Buy"],
    ]);
    expect(draftToActivityImport(buy).isin).toBe("INE000A01011");
    expect(draftToActivityImport({ ...buy, isin: "not an isin" }).isin).toBeUndefined();
  });

  it("leaves a credit that is not called a bonus for the user to map", () => {
    const [credit] = drafts([
      [
        ...row("27-11-2026", "CORPORATE ACTION CREDIT", "EXAMPLE STEEL LTD", "INE000A01011", "17"),
        "CA-Demerger00123456 Cr",
      ],
    ]);
    expect(credit.activityType).toBeFalsy();
  });

  it("still pairs a split that the statement describes alongside a bonus", () => {
    const [leaving, arriving, bonus] = drafts([
      [
        ...row("09-10-2026", "CORPORATE ACTION DEBIT", "EXAMPLE STEEL LTD", "INE000A01011", "70"),
        "CA-Split00787978 Db",
      ],
      [
        ...row("09-10-2026", "CORPORATE ACTION CREDIT", "EXAMPLE STEEL LTD", "INE000A01029", "350"),
        "CA-Split00787978 Cr",
      ],
      [
        ...row("09-10-2026", "CORPORATE ACTION CREDIT", "EXAMPLE PAINTS LTD", "INE111B01015", "5"),
        "CA-Bonus00111111 Cr",
      ],
    ]);
    expect(leaving.subtype).toBe(ACTIVITY_SUBTYPES.CONVERSION_OUT);
    expect(arriving.subtype).toBe(ACTIVITY_SUBTYPES.CONVERSION_IN);
    expect(bonus.activityType).toBe(ActivityType.BUY);
  });
});

// Columns as the CAMS / KFintech CAS parser writes them (synthetic data only).
describe("Mutual fund scheme mergers in a CAMS / KFintech CAS", () => {
  const casHeaders = [
    "Date",
    "Transaction Description",
    "Scheme Name",
    "ISIN",
    "Units",
    "NAV",
    "Amount",
    "Folio No",
    "Comment",
  ];
  const casMapping = {
    fieldMappings: {
      [ImportFormat.DATE]: "Date",
      [ImportFormat.ACTIVITY_TYPE]: "Transaction Description",
      [ImportFormat.SYMBOL]: "Scheme Name",
      [ImportFormat.ISIN]: "ISIN",
      [ImportFormat.QUANTITY]: "Units",
      [ImportFormat.UNIT_PRICE]: "NAV",
      [ImportFormat.AMOUNT]: "Amount",
      [ImportFormat.ACCOUNT]: "Folio No",
      [ImportFormat.COMMENT]: "Comment",
    },
    activityMappings: {
      [ActivityType.BUY]: ["PURCHASE", "SWITCH IN", "REINVESTMENT"],
      [ActivityType.SELL]: ["REDEMPTION", "SWITCH OUT"],
    } as Record<string, string[]>,
    symbolMappings: {},
    accountMappings: { "1000001/01": "acc-1" },
  };
  const leg = (
    label: string,
    scheme: string,
    isin: string,
    units: string,
    nav: string,
    amount: string,
  ) => ["01-Jun-2018", label, scheme, isin, units, nav, amount, "1000001/01", `CAS: ${label}`];
  const casDrafts = (rows: string[][], activityMappings = casMapping.activityMappings) =>
    createDraftActivities(
      rows,
      casHeaders,
      { ...casMapping, activityMappings },
      { ...parseConfig, dateFormat: "auto" },
      "acc-1",
      new Set(["acc-1"]),
    );

  it("turns a merger's switch-out and switch-in into one conversion", () => {
    const drafts = casDrafts([
      leg(
        "CORPORATE ACTION CREDIT",
        "Example Hybrid Fund - Direct - Growth",
        "INF000K01AA1",
        "777.851",
        "52.914",
        "41159.21",
      ),
      leg(
        "CORPORATE ACTION DEBIT",
        "Example Balanced Fund - Direct - Growth",
        "INF000K01BB9",
        "266.532",
        "154.425",
        "41159.21",
      ),
    ]);
    expect(drafts.map((d) => [d.activityType, d.subtype])).toEqual([
      [ActivityType.ADJUSTMENT, ACTIVITY_SUBTYPES.CONVERSION_IN],
      [ActivityType.ADJUSTMENT, ACTIVITY_SUBTYPES.CONVERSION_OUT],
    ]);
    expect(drafts[0].sourceGroupId).toBe(drafts[1].sourceGroupId);
    // No price: the conversion carries the old units' cost, not the merger NAV.
    expect(drafts[0].unitPrice).toBeUndefined();
    expect(drafts.every((d) => d.status !== "error")).toBe(true);
  });

  it("pairs by value when one fund house merges several schemes the same day", () => {
    const drafts = casDrafts(
      [
        leg(
          "CORPORATE ACTION DEBIT",
          "Example Balanced Fund",
          "INF000K01BB9",
          "266.532",
          "154.425",
          "41159.21",
        ),
        leg("CORPORATE ACTION DEBIT", "Example Growth Fund", "INF000K01CC7", "100", "50", "5000"),
        leg(
          "CORPORATE ACTION CREDIT",
          "Example Large Cap Fund",
          "INF000K01DD5",
          "200",
          "25",
          "5000",
        ),
        leg(
          "CORPORATE ACTION CREDIT",
          "Example Hybrid Fund",
          "INF000K01AA1",
          "777.851",
          "52.914",
          "41159.21",
        ),
      ],
      // A mapping saved before mergers were paired doesn't turn them into trades.
      {
        ...casMapping.activityMappings,
        [ActivityType.SELL]: ["REDEMPTION", "SWITCH OUT", "CORPORATE ACTION DEBIT"],
        [ActivityType.BUY]: ["PURCHASE", "CORPORATE ACTION CREDIT"],
      },
    );
    expect(drafts.every((d) => d.activityType === ActivityType.ADJUSTMENT)).toBe(true);
    expect(drafts[0].sourceGroupId).toBe(drafts[3].sourceGroupId);
    expect(drafts[1].sourceGroupId).toBe(drafts[2].sourceGroupId);
    expect(drafts[0].sourceGroupId).not.toBe(drafts[1].sourceGroupId);
  });

  it("pairs by value when one leg has no amount and units x NAV is a paisa off", () => {
    const drafts = casDrafts([
      leg(
        "CORPORATE ACTION DEBIT",
        "Example Balanced Fund",
        "INF000K01BB9",
        "266.532",
        "154.425",
        "",
      ),
      leg("CORPORATE ACTION DEBIT", "Example Growth Fund", "INF000K01CC7", "100", "50", "5000"),
      leg("CORPORATE ACTION CREDIT", "Example Large Cap Fund", "INF000K01DD5", "200", "25", "5000"),
      leg(
        "CORPORATE ACTION CREDIT",
        "Example Hybrid Fund",
        "INF000K01AA1",
        "777.851",
        "52.914",
        "41159.21",
      ),
    ]);
    expect(drafts.every((d) => d.activityType === ActivityType.ADJUSTMENT)).toBe(true);
    expect(drafts[0].sourceGroupId).toBe(drafts[3].sourceGroupId);
    expect(drafts[1].sourceGroupId).toBe(drafts[2].sourceGroupId);
  });
});

describe("Mutual fund segregated portfolios", () => {
  const seg = (label: string, isin: string, qty: string, rate: string, bo = "1") => [
    "24-01-2020",
    label,
    "EXAMPLE ULTRA SHORT BOND FUND",
    isin,
    qty,
    rate,
    "0",
    `120000000000000${bo}`,
  ];

  it("turns a segregation debit and credit into a demerger with the cost share", () => {
    const drafts = draftsFor([
      row("10-02-2018", "BUY", "EXAMPLE ULTRA SHORT BOND FUND", "INF000X01CC3", "310"),
      seg("SEGREGATION DEBIT", "INF000X01CC3", "310", "0"),
      seg("SEGREGATION CREDIT", "INF000X01EE5", "310", "0"),
    ]);
    const [, parent, pocket] = drafts;
    expect(parent.activityType).toBe(ActivityType.ADJUSTMENT);
    expect(parent.subtype).toBe(ACTIVITY_SUBTYPES.SPIN_OFF_OUT);
    expect(parent.unitPrice).toBe("0");
    expect(pocket.activityType).toBe(ActivityType.ADJUSTMENT);
    expect(pocket.subtype).toBe(ACTIVITY_SUBTYPES.SPIN_OFF_IN);
    expect(pocket.sourceGroupId).toBeTruthy();
    expect(pocket.sourceGroupId).toBe(parent.sourceGroupId);
    expect(parent.status).not.toBe("error");
    expect(pocket.status).not.toBe("error");
    const sent = draftToActivityImport(parent);
    expect(sent.subtype).toBe(ACTIVITY_SUBTYPES.SPIN_OFF_OUT);
    expect(Number(sent.unitPrice)).toBe(0);
  });

  it("pairs several segregations of one fund house on one day by units", () => {
    const drafts = draftsFor([
      seg("SEGREGATION DEBIT", "INF000X01CC3", "310", "0"),
      seg("SEGREGATION CREDIT", "INF000X01EE5", "310", "0"),
      seg("SEGREGATION DEBIT", "INF000X01FF1", "120.5", "0"),
      seg("SEGREGATION CREDIT", "INF000X01GG9", "120.5", "0"),
    ]);
    expect(drafts.map((d) => d.subtype)).toEqual([
      ACTIVITY_SUBTYPES.SPIN_OFF_OUT,
      ACTIVITY_SUBTYPES.SPIN_OFF_IN,
      ACTIVITY_SUBTYPES.SPIN_OFF_OUT,
      ACTIVITY_SUBTYPES.SPIN_OFF_IN,
    ]);
    expect(drafts[1].sourceGroupId).toBe(drafts[0].sourceGroupId);
    expect(drafts[3].sourceGroupId).toBe(drafts[2].sourceGroupId);
    expect(drafts[2].sourceGroupId).not.toBe(drafts[0].sourceGroupId);
  });

  it("takes a segregation credit with no debit in at no cost", () => {
    const [pocket] = draftsFor([seg("SEGREGATION CREDIT", "INF000X01EE5", "310", "0")]);
    expect(pocket.activityType).toBe(ActivityType.BUY);
    expect(pocket.unitPrice).toBe("0");
    expect(pocket.status).not.toBe("error");
  });

  it("skips a segregation debit with no credit", () => {
    const [parent] = draftsFor([seg("SEGREGATION DEBIT", "INF000X01CC3", "310", "0")]);
    expect(parent.status).toBe("skipped");
  });
});
