/**
 * ORG-140: roadmap mode. The CEO's goal becomes a draft roadmap that does
 * nothing until the CEO adopts it in the inbox; then scheduler ticks start
 * one item at a time in dependency order, pick work up after a "restart"
 * (a fresh tick with no memory), write a weekly report, respect the
 * department pause, and stop at the token cap with one budget decision.
 */

import { afterEach, describe, expect, it } from "vitest";

import { applyCeoAction } from "../../org/board";
import { resetDecisionEffects } from "../../org/decisionEffects";
import type { Department } from "../../org/department";
import { DAY_MS, draftRoadmap, planRoadmapTick, runRoadmapTick, WEEK_MS } from "../../org/roadmap";
import type { PlanTicket } from "../../org/outputs";
import type { Roadmap } from "../../org/types";
import { createBenchDepartment, edit, type BenchDepartment, type BenchEpicSpec } from "./bench";

const T1: PlanTicket = {
  title: "Rename A",
  type: "chore",
  description: "A becomes A2.",
  acceptance: ["src/a.ts exports A2"],
  scope: ["src/a.ts"],
  deps: [],
};
const T2: PlanTicket = { ...T1, title: "Rename B", description: "B becomes B2.", acceptance: ["src/b.ts exports B2"], scope: ["src/b.ts"] };

let phase = 0;
const spec: BenchEpicSpec = {
  id: "roadmap",
  label: "roadmap",
  message: "Rename A in src/a.ts",
  files: { "package.json": "{}\n", "src/a.ts": "export const A = 1;\n", "src/b.ts": "export const B = 1;\n" },
  get tickets() {
    return phase === 0 ? [T1] : [T2];
  },
  engineer: (v) =>
    v.ticket && !(v.files.get("src/a.ts") ?? "").includes("A2")
      ? [edit("src/a.ts", "const A ", "const A2 ")]
      : !(v.files.get("src/b.ts") ?? "").includes("B2")
        ? [edit("src/b.ts", "const B ", "const B2 ")]
        : [],
  green: (read) => (read("src/a.ts") ?? "").includes("export") && (read("src/b.ts") ?? "").includes("export"),
  expect: { level: "L1", final: {} },
};

const PLAN = {
  title: "Rename the exports",
  milestones: [
    { title: "A first", dueInDays: 30, items: [{ title: "Rename A", intent: "Rename A to A2 in src/a.ts" }] },
    // deps index 0 = it-1; 5 (out of range) and a forward/self index are dropped.
    { title: "Then B", items: [{ title: "Rename B", intent: "Rename B to B2 in src/b.ts", deps: [0, 1, 5] }] },
  ],
};

let bench: BenchDepartment | undefined;
afterEach(async () => {
  resetDecisionEffects();
  phase = 0;
  await bench?.cleanup();
  bench = undefined;
});

const boardOf = (dep: Department) => ({ store: dep.store, chart: dep.chart, ownership: dep.ownership, env: dep.env, now: dep.now });

describe("roadmap mode (ORG-140)", () => {
  it("drafts, waits for adoption, runs items in order across ticks, reports weekly, and closes", async () => {
    bench = await createBenchDepartment(spec, { roadmapPlan: PLAN });
    const dep = bench.dep;
    const drafted = await draftRoadmap(dep, { goal: "Every export has a 2 suffix this quarter", weeks: 12 });
    if (!drafted.ok) throw new Error(drafted.error);
    const rm = drafted.roadmap;
    expect(rm).toMatchObject({ state: "draft", goal: "Every export has a 2 suffix this quarter" });
    expect(rm.items.map((i) => [i.id, i.milestone, i.deps])).toEqual([
      ["it-1", "ms-1", []],
      ["it-2", "ms-2", ["it-1"]],
    ]);
    expect(drafted.decision.effect).toMatchObject({ kind: "roadmap.adopt", ref: rm.id });

    // A draft never runs.
    const idle = await runRoadmapTick(dep, rm.id);
    expect(idle.started).toBeUndefined();
    expect((await dep.store.list("epic")).rows).toHaveLength(0);

    const adopted = await applyCeoAction(boardOf(dep), { action: "answerDecision", id: drafted.decision.id, optionId: "approve" });
    expect(adopted.ok).toBe(true);
    expect((await dep.store.get("roadmap", rm.id))?.state).toBe("active");

    // Tick 1 starts it-1 only (it-2 waits on it), and records the epic on the item.
    const t1 = await runRoadmapTick(dep, rm.id);
    expect(t1.started).toMatchObject({ item: "it-1", fastPath: false });
    const ep1 = t1.started!.epicId!;
    expect((await dep.store.get("epic", ep1))?.state).toBe("done");
    expect(bench.user.get("src/a.ts")).toContain("A2");
    expect((await dep.store.get("roadmap", rm.id))?.items[0].epicId).toBe(ep1);

    // Tick 2, a fresh tick with no memory (a restart): it-2 is next.
    phase = 1;
    const t2 = await runRoadmapTick(dep, rm.id);
    expect(t2.started?.item).toBe("it-2");
    expect(bench.user.get("src/b.ts")).toContain("B2");

    // A week later: the weekly report, then the roadmap closes.
    const later: Department = { ...dep, now: () => bench!.dep.now() + WEEK_MS + DAY_MS };
    const t3 = await runRoadmapTick(later, rm.id);
    expect(t3.report).toMatch(/^MM-/);
    expect(t3.closed).toBe(true);
    const memo = await dep.store.get("memo", t3.report!);
    expect(memo?.subject).toBe("Weekly: Rename the exports");
    expect(memo?.body).toContain("Progress: 2/2 items");
    expect(memo?.body).toContain("## Shipped this week");
    const final = await dep.store.get("roadmap", rm.id);
    expect(final?.state).toBe("done");
    expect(final?.lastWeeklyReportAt).toBeGreaterThan(rm.createdAt);
  }, 60_000);

  it("holds on pause, and stops at the token cap with one budget decision the CEO can raise", async () => {
    bench = await createBenchDepartment(spec, { roadmapPlan: PLAN });
    const dep = bench.dep;
    const drafted = await draftRoadmap(dep, { goal: "Rename things", budgetTokens: 1_000 });
    if (!drafted.ok) throw new Error(drafted.error);
    const id = drafted.roadmap.id;
    await applyCeoAction(boardOf(dep), { action: "answerDecision", id: drafted.decision.id, optionId: "approve" });

    expect((await applyCeoAction(boardOf(dep), { action: "pause" })).changed).toContain(id);
    expect((await runRoadmapTick(dep, id)).started).toBeUndefined();
    expect((await dep.store.list("epic")).rows).toHaveLength(0);
    await applyCeoAction(boardOf(dep), { action: "resume" });
    expect((await dep.store.get("roadmap", id))?.state).toBe("active");

    // The first epic's seat sessions alone pass the 1k cap (the ledger counts them).
    const t1 = await runRoadmapTick(dep, id);
    expect(t1.started?.item).toBe("it-1");
    phase = 1;
    const capped = await runRoadmapTick(dep, id);
    expect(capped.plan.overBudget).toBe(true);
    expect(capped.plan.spend.tokens).toBeGreaterThan(1_000);
    expect(capped.started).toBeUndefined();
    // Asked once: the next tick finds the same open decision.
    const again = await runRoadmapTick(dep, id);
    expect(again.budgetDecision).toBe(capped.budgetDecision);
    const ask = await dep.store.get("decision", capped.budgetDecision!);
    expect(ask?.effect).toMatchObject({ kind: "budget.extend", ref: id, data: { tokens: "500" } });
    await applyCeoAction(boardOf(dep), { action: "answerDecision", id: capped.budgetDecision!, optionId: "approve" });
    expect((await dep.store.get("roadmap", id))?.budget?.tokens).toBe(1_500);
    // Still over: a new ask, nothing starts. With room, it-2 starts.
    const still = await runRoadmapTick(dep, id);
    expect(still.budgetDecision).not.toBe(capped.budgetDecision);
    expect(still.started).toBeUndefined();
    const r = (await dep.store.get("roadmap", id))!;
    await dep.store.put("roadmap", { ...r, budget: { tokens: 1_000_000 } }, { actor: "ceo" });
    expect((await runRoadmapTick(dep, id)).started?.item).toBe("it-2");
  }, 60_000);
});

describe("planRoadmapTick", () => {
  const T = 1_000_000;
  const roadmap = (over: Partial<Roadmap> = {}): Roadmap => ({
    schemaVersion: 1,
    id: "RM-1",
    title: "r",
    goal: "g",
    period: { start: T, end: T + 10 * WEEK_MS },
    milestones: [{ id: "ms-1", title: "m" }],
    items: [
      { id: "it-1", milestone: "ms-1", title: "a", intent: "a", deps: [], epicId: "EP-1" },
      { id: "it-2", milestone: "ms-1", title: "b", intent: "b", deps: ["it-1"] },
      { id: "it-3", milestone: "ms-1", title: "c", intent: "c", deps: [] },
    ],
    state: "active",
    author: "head-of-engineering",
    createdAt: T,
    updatedAt: T,
    ...over,
  });
  const epic = (state: "open" | "done" | "paused") => ({ schemaVersion: 1 as const, id: "EP-1", title: "e", intent: "e", state, createdAt: T, updatedAt: T });
  const ticket = (state: string, updatedAt = T) =>
    ({ schemaVersion: 1, id: "KX-1", epicId: "EP-1", type: "chore", title: "t", description: "", acceptance: [], scope: ["a"], priority: "P2", risk: "L1", state, reporter: "pm", deps: [], createdAt: T, updatedAt }) as never;

  it("continues a moving epic before starting anything, and retries an unchanged one at most daily", () => {
    const base = { roadmap: roadmap(), epics: [epic("open")], tickets: [ticket("ready")], ledger: [], now: T + 1 };
    expect(planRoadmapTick(base)).toMatchObject({ continueEpics: ["EP-1"] });
    const driven = new Map([["EP-1", T + 1]]);
    expect(planRoadmapTick({ ...base, now: T + 2, lastDriven: driven }).continueEpics).toEqual([]);
    expect(planRoadmapTick({ ...base, now: T + 2 + DAY_MS, lastDriven: driven }).continueEpics).toEqual(["EP-1"]);
    expect(planRoadmapTick({ ...base, tickets: [ticket("ready", T + 5)], now: T + 6, lastDriven: driven }).continueEpics).toEqual(["EP-1"]);
  });

  it("waits on a person, then starts the first item whose deps are done; nothing after the period or when not active", () => {
    const waiting = planRoadmapTick({ roadmap: roadmap(), epics: [epic("open")], tickets: [ticket("escalated")], ledger: [], now: T + 1 });
    expect(waiting.continueEpics).toEqual([]);
    expect(waiting.startItem).toBeUndefined();
    const next = planRoadmapTick({ roadmap: roadmap(), epics: [epic("done")], tickets: [ticket("done")], ledger: [], now: T + 1 });
    expect(next.startItem?.id).toBe("it-2");
    expect(planRoadmapTick({ roadmap: roadmap(), epics: [epic("done")], tickets: [], ledger: [], now: T + 11 * WEEK_MS })).toMatchObject({ expired: true });
    expect(planRoadmapTick({ roadmap: roadmap({ state: "paused" }), epics: [epic("done")], tickets: [], ledger: [], now: T + 1 }).startItem).toBeUndefined();
    expect(planRoadmapTick({ roadmap: roadmap(), epics: [epic("paused")], tickets: [], ledger: [], now: T + 1 }).startItem).toBeUndefined();
  });

  it("counts the epics' ledger rows (direct and through tickets) against the cap", () => {
    const ledger = [
      { schemaVersion: 1 as const, id: "LG-1", seat: "s", epicId: "EP-1", model: "m", tokensIn: 400, tokensOut: 100, wallMs: 0, steps: 0, at: T },
      { schemaVersion: 1 as const, id: "LG-2", seat: "s", ticketId: "KX-1", model: "m", tokensIn: 400, tokensOut: 100, wallMs: 0, steps: 0, at: T },
      { schemaVersion: 1 as const, id: "LG-3", seat: "s", epicId: "EP-9", model: "m", tokensIn: 9_000, tokensOut: 0, wallMs: 0, steps: 0, at: T },
    ];
    const p = planRoadmapTick({ roadmap: roadmap({ budget: { tokens: 1_000 } }), epics: [epic("done")], tickets: [ticket("done")], ledger, now: T + 1 });
    expect(p).toMatchObject({ overBudget: true, spend: { tokens: 1_000, budget: 1_000 } });
    expect(p.startItem).toBeUndefined();
  });
});
