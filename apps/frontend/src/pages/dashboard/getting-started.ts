// The India getting-started steps, ticked from what the app already holds,
// so a first-time user sees what is left without ticking anything by hand.

export interface GettingStartedFacts {
  accounts: number;
  activities: number;
  gmailConnected: boolean;
  /** Health issues at warning level or above. */
  openIssues: number;
  /** Pages the person opened from this card. */
  visited: string[];
}

export interface GettingStartedStep {
  id: string;
  title: string;
  detail: string;
  to: string;
  done: boolean;
}

export function gettingStartedSteps(facts: GettingStartedFacts): GettingStartedStep[] {
  const hasData = facts.activities > 0;
  return [
    {
      id: "accounts",
      title: "Add your demat and broker accounts",
      detail: "One account for each broker (Zerodha, Upstox…) and one for your mutual funds.",
      to: "/settings/accounts",
      done: facts.accounts > 0,
    },
    {
      id: "import",
      title: "Import your statements",
      detail:
        "CDSL or NSDL e-CAS for shares, CAMS or KFintech CAS for funds, and contract notes or tradebooks for the prices you paid.",
      to: "/import",
      done: hasData,
    },
    {
      id: "gmail",
      title: "Fetch new contract notes from Gmail",
      detail: "Connect Gmail once with an app password; new trades then come in with one click.",
      to: "/import",
      done: facts.gmailConnected,
    },
    {
      id: "health",
      title: "Fix anything flagged",
      detail: "Missing prices, sales with no matching purchase and similar problems.",
      to: "/health",
      done: hasData && facts.openIssues === 0,
    },
    {
      id: "performance",
      title: "See how your investments are doing",
      detail: "Returns a year (XIRR) against a benchmark, by month, quarter and year.",
      to: "/insights?tab=performance",
      done: facts.visited.includes("performance"),
    },
    {
      id: "tax",
      title: "See your capital gains and tax",
      detail: "Each sale's workings, how the tax adds up, and the ClearTax and ITR files.",
      to: "/tax",
      done: facts.visited.includes("tax"),
    },
  ];
}
