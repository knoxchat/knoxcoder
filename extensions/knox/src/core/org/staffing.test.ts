import { describe, expect, it } from "vitest";

import { seededRng } from "../context/memory/brain/thompson";
import type { OrgChart, StaffedSeat } from "./orgChart";
import { rate, type Scorecard } from "./scorecard";
import { pickModel, redHistory, staffingTier } from "./staffing";
import type { LedgerEntry } from "./types";

const seat = (over: Partial<StaffedSeat["seat"]> = {}): Pick<StaffedSeat, "seat" | "charter"> =>
  ({ seat: { id: "engineer-1", tier: "mid", ...over }, charter: { role: "engineer" } }) as unknown as Pick<StaffedSeat, "seat" | "charter">;
const models = (over: Partial<OrgChart["models"]> = {}): OrgChart["models"] => ({
  tiers: { low: ["haiku"], mid: ["sonnet-a", "sonnet-b"], top: ["opus"] },
  pins: {},
  ...over,
});
const card = (model: string, k: number, n: number): Scorecard => ({ key: `engineer×${model}`, success: rate(k, n) }) as Scorecard;

describe("staffing tier (ORG-085)", () => {
  it("promotes hard tickets and repeated reds, never past top, and not on a tight budget", () => {
    expect(staffingTier({ seatTier: "mid", redSessions: 0, budgetTight: false })).toEqual({ tier: "mid", reasons: [] });
    expect(staffingTier({ seatTier: "low", ticket: { risk: "L3" }, redSessions: 0, budgetTight: false }).tier).toBe("top");
    expect(staffingTier({ seatTier: "mid", ticket: { risk: "L1", estimate: 8 }, redSessions: 0, budgetTight: false }).tier).toBe("top");
    expect(staffingTier({ seatTier: "low", ticket: { risk: "L1", estimate: 2 }, redSessions: 2, budgetTight: false })).toEqual({
      tier: "mid",
      reasons: ["2 red sessions on this ticket: one tier up"],
    });
    expect(staffingTier({ seatTier: "top", redSessions: 5, budgetTight: false }).tier).toBe("top");
    expect(staffingTier({ seatTier: "low", ticket: { risk: "L3" }, redSessions: 3, budgetTight: true }).tier).toBe("low");
  });
});

describe("model choice (ORG-085)", () => {
  const tier = { tier: "mid" as const, reasons: [] };

  it("honours a seat pin, then a role pin", () => {
    expect(pickModel({ staffed: seat({ model: "pinned" }), models: models({ pins: { engineer: "role-pin" } }), tier, cards: [], rng: Math.random }).model).toBe("pinned");
    expect(pickModel({ staffed: seat(), models: models({ pins: { engineer: "role-pin" } }), tier, cards: [], rng: Math.random })).toMatchObject({
      model: "role-pin",
      reason: "role engineer pins role-pin",
    });
  });

  it("samples the better model more often, and still explores", () => {
    const cards = [card("sonnet-a", 18, 20), card("sonnet-b", 4, 20)];
    const rng = seededRng(7);
    const picks = { "sonnet-a": 0, "sonnet-b": 0 } as Record<string, number>;
    for (let i = 0; i < 400; i++) {
      picks[pickModel({ staffed: seat(), models: models(), tier, cards, rng }).model!]++;
    }
    expect(picks["sonnet-a"]).toBeGreaterThan(360);
    // With no record either way, both get picked.
    const fresh = { "sonnet-a": 0, "sonnet-b": 0 } as Record<string, number>;
    for (let i = 0; i < 200; i++) {
      fresh[pickModel({ staffed: seat(), models: models(), tier, cards: [], rng }).model!]++;
    }
    expect(fresh["sonnet-a"]).toBeGreaterThan(50);
    expect(fresh["sonnet-b"]).toBeGreaterThan(50);
  });

  it("demotes a model that went red on the ticket, unless it is the only one", () => {
    const rng = seededRng(1);
    for (let i = 0; i < 20; i++) {
      expect(pickModel({ staffed: seat(), models: models(), tier, cards: [card("sonnet-a", 20, 20)], demoted: ["sonnet-a"], rng }).model).toBe("sonnet-b");
    }
    const solo = pickModel({ staffed: seat(), models: models({ tiers: { low: [], mid: ["only"], top: [] } }), tier, cards: [], demoted: ["only"], rng });
    expect(solo.model).toBe("only");
  });

  it("falls back to a lower tier's list, then to the chat model", () => {
    const top = { tier: "top" as const, reasons: [] };
    expect(pickModel({ staffed: seat(), models: models({ tiers: { low: ["haiku"], mid: [], top: [] } }), tier: top, cards: [], rng: Math.random }).model).toBe("haiku");
    expect(pickModel({ staffed: seat(), models: { tiers: { low: [], mid: [], top: [] }, pins: {} }, tier: top, cards: [], rng: Math.random }).model).toBeUndefined();
  });

  it("counts reds per ticket and per model", () => {
    const l = (model: string, oracle: LedgerEntry["oracle"], ticketId = "KX-1") => ({ model, oracle, ticketId }) as LedgerEntry;
    expect(redHistory([l("a", "fail"), l("a", "fail"), l("b", "fail"), l("a", "pass"), l("a", "fail", "KX-2")], "KX-1")).toEqual({ red: 3, models: ["a"] });
  });
});
