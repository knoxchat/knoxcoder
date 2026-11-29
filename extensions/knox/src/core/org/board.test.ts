import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { orgColumnOf, ORG_BOARD_COLUMNS } from "../protocol/org";
import { applyCeoAction, artifactDetail, buildBoardSnapshot, ceoTransitions, ledgerSummary, type BoardContext } from "./board";
import { workflowEnvFor } from "./department";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import { TICKET_STATES, type Ticket } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let ctx: BoardContext;

function ticket(n: number, over: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1,
    id: `KX-${n}`,
    type: "feature",
    title: `Ticket ${n}`,
    description: "token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 leaked",
    acceptance: [
      { id: "ac-1", text: "it works", met: false },
      { id: "ac-2", text: "it has a test", met: true, evidence: { kind: "test", name: "a.test.ts", passed: true } },
    ],
    scope: ["src/**"],
    priority: "P2",
    risk: "L1",
    state: "ready",
    reporter: "product-manager",
    assignee: "engineer-1",
    deps: [],
    createdAt: T,
    updatedAt: T + n,
    ...over,
  };
}

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-board-"));
  store = await openOrgStore({ workspaceDir: "/ws/board", globalDir: tmp, now: () => T });
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  ctx = { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now: () => T + 1_000 };
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("board columns", () => {
  it("places every state in a column or off the board", () => {
    for (const state of TICKET_STATES) {
      const col = orgColumnOf(state);
      expect(col === null || ORG_BOARD_COLUMNS.includes(col), state).toBe(true);
    }
    expect(orgColumnOf("cancelled")).toBeNull();
    expect(orgColumnOf("blocked")).toBe("triaged");
    expect(orgColumnOf("qa")).toBe("approved");
  });
});

describe("board snapshot (ORG-040)", () => {
  it("is empty for a new store and reads without writing", async () => {
    const snap = await buildBoardSnapshot(ctx);
    expect(snap).toMatchObject({ enabled: true, ok: true, cards: [], inbox: [], seq: 0, preset: "standard" });
    expect(snap.seats.length).toBeGreaterThan(4);
    expect(snap.seats.every((s) => s.status === "idle")).toBe(true);
    expect(await store.latestSeq()).toBe(0);
  });

  it("builds cards, seats, epics, budget, oracle badge, and inbox", async () => {
    const by = { actor: "product-manager" };
    await store.put("epic", { schemaVersion: 1, id: "EP-1", title: "Flag", intent: "add a flag", state: "open", budget: { tokens: 10_000 }, createdAt: T, updatedAt: T }, by);
    await store.put("ticket", ticket(1, { epicId: "EP-1", state: "in_progress", priority: "P1" }), by);
    await store.put("ticket", ticket(2, { epicId: "EP-1", state: "blocked", blockedBy: ["DR-1"], assignee: "engineer-2" }), by);
    await store.put("ticket", ticket(3, { state: "cancelled" }), by);
    await store.put("ticket", ticket(4, { state: "landed" }), by);
    await store.put(
      "changeRequest",
      { schemaVersion: 1, id: "CR-1", ticketId: "KX-1", author: "engineer-1", branch: "knox/kx-1", worktree: "/w", baseCommit: "a".repeat(40), headDiffHash: "b".repeat(64), diffstat: { "src/a.ts": { added: 1, removed: 0 } }, oracles: [{ kind: "build", passed: false }], state: "open", createdAt: T, updatedAt: T },
      by,
    );
    await store.put("ledger", { schemaVersion: 1, id: "LG-1", seat: "engineer-1", ticketId: "KX-1", model: "m", tokensIn: 100, tokensOut: 50, costUsd: 0.5, wallMs: 10, steps: 2, oracle: "fail", at: T }, by);
    await store.put(
      "decision",
      { schemaVersion: 1, id: "DR-1", from: "engineering-manager", question: "Which API?", options: [{ id: "a", label: "A" }, { id: "b", label: "B" }], recommendation: "a", blocking: ["KX-2"], state: "open", createdAt: T },
      by,
    );

    const snap = await buildBoardSnapshot(ctx);
    expect(snap.cards.map((c) => c.id)).toEqual(["KX-1", "KX-4", "KX-2"]);
    const kx1 = snap.cards[0];
    expect(kx1).toMatchObject({ column: "in_progress", oracle: "fail", acMet: 1, acTotal: 2, budget: { usedTokens: 150, costUsd: 0.5 } });
    expect(snap.cards.find((c) => c.id === "KX-2")).toMatchObject({ column: "triaged", flag: "blocked", oracle: "none" });
    expect(snap.seats.find((s) => s.id === "engineer-1")).toMatchObject({ status: "working", ticketId: "KX-1" });
    expect(snap.seats.find((s) => s.id === "engineer-2")?.status).toBe("parked");
    expect(snap.epics).toEqual([expect.objectContaining({ id: "EP-1", tickets: 2, done: 0, budget: { usedTokens: 150, allowanceTokens: 10_000, costUsd: 0.5 } })]);
    expect(snap.inbox.map((i) => [i.kind, i.id])).toEqual([
      ["decision", "DR-1"],
      ["acceptance", "KX-4"],
    ]);
    expect(snap.seq).toBe(await store.latestSeq());
  });
});

describe("ticket detail", () => {
  it("redacts text, lists guarded CEO moves, and binds reviews to the head", async () => {
    await store.put("ticket", ticket(1, { state: "in_review" }), { actor: "engineer-1" });
    await store.put(
      "changeRequest",
      { schemaVersion: 1, id: "CR-1", ticketId: "KX-1", author: "engineer-1", branch: "knox/kx-1", worktree: "/w", baseCommit: "a".repeat(40), headDiffHash: "b".repeat(64), diffstat: {}, oracles: [], state: "open", createdAt: T, updatedAt: T },
      { actor: "engineer-1" },
    );
    await store.put(
      "review",
      { schemaVersion: 1, id: "RV-1", changeRequestId: "CR-1", diffHash: "c".repeat(64), reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: T },
      { actor: "tech-lead" },
    );
    const detail = await artifactDetail(ctx, "KX-1");
    expect(detail?.kind).toBe("ticket");
    if (detail?.kind !== "ticket") {
      return;
    }
    expect(detail.ticket.description).not.toContain("sk-ant-api03");
    expect(detail.reviews).toEqual([expect.objectContaining({ id: "RV-1", current: false })]);
    expect(detail.changeRequest?.patch).toBeUndefined();
    expect(detail.ceoTransitions).toContain("cancelled");
    expect(detail.ceoTransitions).not.toContain("approved");
    expect(detail.ceoTransitions).not.toContain("blocked");
    expect(detail.ticket.acceptance[1].evidence).toBe("test a.test.ts: pass");
    expect(detail.timeline.map((e) => e.kind)).toEqual(["ticket", "changeRequest"]);
    expect(await artifactDetail(ctx, "nope")).toBeUndefined();
    expect(await artifactDetail(ctx, "KX-99")).toBeUndefined();
  });
});

describe("CEO actions go through the guards", () => {
  it("cannot approve, land, or block a ticket", async () => {
    await store.put("ticket", ticket(1, { state: "in_review" }), { actor: "engineer-1" });
    for (const to of ["approved", "landed", "queued", "blocked"]) {
      const r = await applyCeoAction(ctx, { action: "transition", ticketId: "KX-1", to });
      expect(r.ok, to).toBe(false);
    }
    expect((await store.get("ticket", "KX-1"))?.state).toBe("in_review");
  });

  it("cancels, re-prioritises, comments, and pauses / resumes", async () => {
    await store.put("epic", { schemaVersion: 1, id: "EP-1", title: "E", intent: "x", state: "open", createdAt: T, updatedAt: T }, { actor: "head-of-engineering" });
    await store.put("ticket", ticket(1, { epicId: "EP-1" }), { actor: "product-manager" });
    expect(await applyCeoAction(ctx, { action: "reprioritise", ticketId: "KX-1", priority: "P0" })).toMatchObject({ ok: true, changed: ["KX-1"] });
    expect((await store.get("ticket", "KX-1"))?.priority).toBe("P0");

    const c = await applyCeoAction(ctx, { action: "comment", id: "KX-1", body: "please hurry" });
    expect(c.ok).toBe(true);
    const memo = await store.get("memo", c.changed[0]);
    expect(memo).toMatchObject({ from: "ceo", to: { kind: "seat", seat: "engineer-1" }, links: ["KX-1"] });
    expect((await applyCeoAction(ctx, { action: "comment", id: "KX-1", body: "  " })).ok).toBe(false);

    expect(await applyCeoAction(ctx, { action: "pause" })).toMatchObject({ ok: true, changed: ["EP-1"] });
    expect((await buildBoardSnapshot(ctx)).paused).toBe(true);
    expect((await applyCeoAction(ctx, { action: "pause", epicId: "EP-1" })).ok).toBe(false);
    expect(await applyCeoAction(ctx, { action: "resume", epicId: "EP-1" })).toMatchObject({ ok: true });
    expect((await buildBoardSnapshot(ctx)).paused).toBe(false);

    expect(await applyCeoAction(ctx, { action: "cancel", ticketId: "KX-1" })).toMatchObject({ ok: true });
    expect((await store.get("ticket", "KX-1"))?.state).toBe("cancelled");
    const events = await store.history("ticket", "KX-1");
    expect(events.at(-1)?.actor).toBe("ceo");
  });

  it("answers a decision and unparks only tickets it alone blocked", async () => {
    await store.put("ticket", ticket(1, { state: "blocked", blockedBy: ["DR-1"], estimate: 2 }), { actor: "engineering-manager" });
    await store.put("ticket", ticket(2, { state: "blocked", blockedBy: ["DR-1", "DR-2"], estimate: 2 }), { actor: "engineering-manager" });
    const dr = (id: string, blocking: string[]) => ({ schemaVersion: 1, id, from: "engineering-manager", question: "Q?", options: [{ id: "a", label: "A" }, { id: "b", label: "B" }], blocking, state: "open", createdAt: T });
    await store.put("decision", dr("DR-1", ["KX-1", "KX-2"]), { actor: "engineering-manager" });
    await store.put("decision", dr("DR-2", ["KX-2"]), { actor: "engineering-manager" });

    expect((await applyCeoAction(ctx, { action: "answerDecision", id: "DR-1" })).ok).toBe(false);
    expect((await applyCeoAction(ctx, { action: "answerDecision", id: "DR-1", optionId: "zz" })).ok).toBe(false);
    const r = await applyCeoAction(ctx, { action: "answerDecision", id: "DR-1", optionId: "b" });
    expect(r).toMatchObject({ ok: true, changed: ["DR-1", "KX-1"] });
    expect(await store.get("decision", "DR-1")).toMatchObject({ state: "answered", answer: { optionId: "b" } });
    expect((await store.get("ticket", "KX-1"))?.state).toBe("ready");
    expect((await store.get("ticket", "KX-2"))?.state).toBe("blocked");
    expect((await applyCeoAction(ctx, { action: "answerDecision", id: "DR-1", optionId: "a" })).ok).toBe(false);
  });

  it("accepts a landed ticket with CEO evidence on the open criteria only", async () => {
    await store.put("ticket", ticket(1, { state: "landed" }), { actor: "release" });
    expect(await ceoTransitions(ctx, (await store.get("ticket", "KX-1"))!)).not.toContain("accepted");
    expect((await applyCeoAction(ctx, { action: "accept", ticketId: "KX-1" })).ok).toBe(true);
    const t = await store.get("ticket", "KX-1");
    expect(t?.state).toBe("done");
    expect(t?.acceptance[0].evidence).toEqual({ kind: "ceo", at: T + 1_000 });
    expect(t?.acceptance[1].evidence?.kind).toBe("test");
    expect((await applyCeoAction(ctx, { action: "accept", ticketId: "KX-1" })).ok).toBe(false);
  });

  it("adds the CEO approval to an L3 RFC once, and can reject", async () => {
    const rfc = { schemaVersion: 1, id: "RFC-1", title: "Auth", author: "architect", risk: "L3", problem: "p", options: [{ title: "a", summary: "s" }], state: "in_review", approvals: [], createdAt: T, updatedAt: T };
    await store.put("rfc", rfc, { actor: "architect" });
    expect((await buildBoardSnapshot(ctx)).inbox.map((i) => i.kind)).toEqual(["rfc"]);
    expect(await applyCeoAction(ctx, { action: "approveRfc", id: "RFC-1" })).toMatchObject({ ok: true, changed: ["RFC-1"] });
    expect(await applyCeoAction(ctx, { action: "approveRfc", id: "RFC-1" })).toMatchObject({ ok: true, changed: [] });
    expect((await buildBoardSnapshot(ctx)).inbox).toEqual([]);
    expect(await applyCeoAction(ctx, { action: "rejectRfc", id: "RFC-1" })).toMatchObject({ ok: true });
    expect((await store.get("rfc", "RFC-1"))?.state).toBe("rejected");
  });

  it("refuses unknown actions without throwing", async () => {
    expect(await applyCeoAction(ctx, { action: "nuke" } as never)).toMatchObject({ ok: false });
    expect(await applyCeoAction(ctx, { action: "reprioritise", ticketId: "KX-1", priority: "P9" as never })).toMatchObject({ ok: false });
  });
});

describe("ledger summary (ORG-047)", () => {
  it("groups by epic, seat, and model, cost only when priced", async () => {
    const by = { actor: "engineer-1" };
    await store.put("ticket", ticket(1, { epicId: "EP-1" }), by);
    const row = (n: number, over: Record<string, unknown>) => ({ schemaVersion: 1, id: `LG-${n}`, seat: "engineer-1", model: "m1", tokensIn: 10, tokensOut: 5, wallMs: 1, steps: 1, at: T + n, ...over });
    await store.put("ledger", row(1, { ticketId: "KX-1", costUsd: 0.25 }), by);
    await store.put("ledger", row(2, { seat: "tech-lead", model: "m2", oracle: "fail" }), by);
    const s = await ledgerSummary(ctx);
    expect(s.total).toMatchObject({ tokensIn: 20, tokensOut: 10, costUsd: 0.25, sessions: 2, redOracles: 1 });
    expect(s.byEpic.map((g) => g.key).sort()).toEqual(["(none)", "EP-1"]);
    expect(s.byModel.find((g) => g.key === "m2")?.costUsd).toBeUndefined();
    expect(s.recent.map((r) => r.id)).toEqual(["LG-2", "LG-1"]);
  });
});
