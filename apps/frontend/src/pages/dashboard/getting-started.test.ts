import { describe, expect, it } from "vitest";
import { gettingStartedSteps } from "./getting-started";

const facts = {
  accounts: 0,
  activities: 0,
  gmailConnected: false,
  openIssues: 0,
  visited: [] as string[],
};

describe("getting started", () => {
  it("starts with nothing done", () => {
    expect(gettingStartedSteps(facts).filter((s) => s.done)).toHaveLength(0);
  });

  it("ticks steps from what the app holds", () => {
    const steps = gettingStartedSteps({
      accounts: 2,
      activities: 40,
      gmailConnected: true,
      openIssues: 1,
      visited: ["tax"],
    });
    const done = Object.fromEntries(steps.map((s) => [s.id, s.done]));
    expect(done).toEqual({
      accounts: true,
      import: true,
      gmail: true,
      health: false,
      performance: false,
      tax: true,
    });
  });

  it("does not call an empty portfolio healthy", () => {
    const health = gettingStartedSteps({ ...facts, accounts: 1 }).find((s) => s.id === "health");
    expect(health?.done).toBe(false);
  });
});
