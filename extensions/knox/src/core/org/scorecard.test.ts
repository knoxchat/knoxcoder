import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { buildOrgChart } from "./orgChart";
import { loadBuiltinCharters } from "./roles/charter";
import { computeScorecards, loadScorecardData, rate, type ScorecardData } from "./scorecard";
import type { OrgEvent } from "./store/events";
import { openOrgStore } from "./store/orgStore";
import type { ChangeRequest, LedgerEntry, Review, Ticket, TicketState } from "./types";

const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
if (!built.ok) {
  throw new Error("chart");
}
const chart = built.chart;

const ticket = (n: number, state: TicketState, acMet: number, over: Partial<Ticket> = {}): Ticket =>
  ({
    id: `KX-${n}`,
    state,
    estimate: 2,
    assignee: "engineer-1",
    acceptance: [
      { id: "ac-1", text: "a", met: acMet >= 1 },
      { id: "ac-2", text: "b", met: acMet >= 2 },
    ],
    ...over,
  }) as Ticket;
const cr = (n: number, author: string): ChangeRequest => ({ id: `CR-${n}`, ticketId: `KX-${n}`, author, createdAt: n }) as ChangeRequest;
const review = (n: number, cr: number, verdict: Review["verdict"]): Review => ({ id: `RV-${n}`, changeRequestId: `CR-${cr}`, verdict, createdAt: n }) as Review;
const session = (n: number, seat: string, ticketId: string, model: string, oracle?: LedgerEntry["oracle"], tokens = 1000): LedgerEntry =>
  ({ id: `LG-${n}`, seat, ticketId, model, tokensIn: tokens, tokensOut: 0, costUsd: 0.01, wallMs: 1, steps: 1, oracle, at: n }) as LedgerEntry;
const trail = (id: string, states: TicketState[]): OrgEvent[] =>
  states.map((s, i) => ({ seq: i + 1, kind: "ticket", id, row: { state: s } }) as unknown as OrgEvent);

describe("scorecards (ORG-084)", () => {
  it("smooths rates with a Beta prior", () => {
    expect(rate(2, 2)).toEqual({ k: 2, n: 2, mean: 0.75 });
    expect(rate(0, 0)).toEqual({ k: 0, n: 0, mean: 0.5 });
    expect(rate(9, 10, { alpha: 1, beta: 9 }).mean).toBe(0.5);
  });

  it("attributes outcomes to the implementer and its model, and costs every seat's sessions", () => {
    const data: ScorecardData = {
      tickets: [
        ticket(1, "done", 2),
        ticket(2, "done", 1),
        ticket(3, "in_progress", 0, { assignee: "engineer-2" }),
        ticket(4, "done", 2, { assignee: "engineer-2" }),
      ],
      changeRequests: [cr(1, "engineer-1"), cr(2, "engineer-1"), cr(3, "engineer-2"), cr(4, "engineer-2")],
      reviews: [review(1, 1, "approve"), review(2, 2, "request_changes"), review(3, 2, "approve"), review(4, 3, "comment"), review(5, 4, "approve")],
      ledger: [
        session(1, "engineer-1", "KX-1", "model-a", "pass"),
        session(2, "engineer-1", "KX-2", "model-a", "fail"),
        session(3, "engineer-1", "KX-2", "model-a", "pass"),
        session(4, "engineer-2", "KX-3", "model-b", "fail"),
        session(5, "engineer-2", "KX-4", "model-b", "pass"),
        session(6, "tech-lead", "KX-1", "model-a", undefined, 500),
      ],
      incidents: [{ id: "IN-1", culprit: "KX-4" } as never],
      ticketEvents: new Map([
        ["KX-1", trail("KX-1", ["ready", "in_progress", "in_review", "approved", "qa", "queued", "landing", "landed", "done"])],
        ["KX-2", trail("KX-2", ["ready", "in_progress", "in_review", "changes_requested", "in_progress", "in_review", "approved", "queued", "in_progress", "in_review", "queued", "landed", "done"])],
        ["KX-3", trail("KX-3", ["ready", "in_progress"])],
        ["KX-4", trail("KX-4", ["ready", "in_progress", "queued", "landed", "accepted", "in_progress", "queued", "landed", "done"])],
      ]),
    };
    const { bySeat, byRoleModel, outcomes } = computeScorecards(data, chart);
    expect(outcomes.map((o) => [o.ticketId, o.success, o.bounced, o.reopened, o.reverted])).toEqual([
      ["KX-1", true, 0, false, false],
      ["KX-2", false, 1, false, false],
      ["KX-3", false, 0, false, false],
      ["KX-4", false, 0, true, true],
    ]);
    const e1 = bySeat.find((c) => c.seat === "engineer-1")!;
    expect(e1).toMatchObject({
      role: "engineer",
      tickets: 2,
      sessions: 3,
      firstPassApproval: { k: 1, n: 2 },
      redOracle: { k: 1, n: 3 },
      bounces: 1,
      acHit: { k: 3, n: 4 },
      success: { k: 1, n: 2 },
      points: 4,
      tokens: 3000,
      tokensPerPoint: 750,
    });
    const e2 = bySeat.find((c) => c.seat === "engineer-2")!;
    expect(e2).toMatchObject({ reverts: 1, reopen: { k: 1, n: 1 }, firstPassApproval: { k: 1, n: 1 } });
    // The reviewer is costed, but owns no outcomes.
    expect(bySeat.find((c) => c.seat === "tech-lead")).toMatchObject({ tickets: 0, sessions: 1, tokens: 500 });
    expect(byRoleModel.map((c) => [c.key, c.tickets])).toEqual([
      ["engineer×model-a", 2],
      ["engineer×model-b", 2],
      ["tech-lead×model-a", 0],
    ]);
  });

  it("reads the whole event log past one page", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-score-"));
    const store = await openOrgStore({ workspaceDir: "/ws/score", globalDir: tmp, now: () => 1 });
    try {
      const t = { schemaVersion: 1, id: "KX-1", type: "feature", title: "t", description: "", acceptance: [], scope: ["a"], priority: "P2", risk: "L1", state: "ready", reporter: "product-manager", deps: [], createdAt: 1, updatedAt: 1 } as Ticket;
      for (let i = 0; i < 5_003; i++) {
        await store.put("ticket", { ...t, state: i % 2 ? "ready" : "in_progress", updatedAt: i + 1 }, { actor: "engineering-manager" });
      }
      const data = await loadScorecardData(store);
      expect(data.ticketEvents.get("KX-1")).toHaveLength(5_003);
    } finally {
      await store.close();
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  }, 60_000);
});
