/**
 * ORG-123 soak: 200 tickets through the dispatcher and the merge queue on a
 * real org.sqlite file.
 *
 * Gates: the file stays flat after GC (no free pages, the second 100
 * tickets cost no more than the first), the dispatcher's p95 scheduling
 * tick is under 5 ms, and no worktree outlives its ticket. Every ticket gets
 * a superseded head first (an orphan patch for GC), every tenth depends on
 * the one before (the dispatcher orders them), and a few edit the same file
 * as an earlier ticket from a stale base (the queue bounces them).
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { workflowEnvFor, type Department } from "../../org/department";
import { dispatchTickets } from "../../org/dispatcher";
import { gcDepartment, orgStoreBytes } from "../../org/gc";
import { enqueueLand, mergeQueueStats, resetMergeQueues } from "../../org/mergeQueue";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { upsertChangeRequest } from "../../org/stages/common";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { Ticket } from "../../org/types";
import { PriorityGate } from "../../tools/subagent/workPool";
import { createMemoryIde, createMemoryLander, createMemoryWorktrees, createPredicateVerifier, USER_ROOT, type Files } from "./fixtures";

let tmp: string;
let store: OrgStore;
let clock = 1_700_000_000_000;
const now = () => ++clock;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-soak-"));
  store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
  resetMergeQueues();
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

const N = 200;
/** Tickets that edit `src/shared.ts` from a stale base: KX-7 lands there first (first half), KX-120 (second half, P1). */
const CONFLICTING = new Set([41, 97, 151]);


function setup() {
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);
  const user: Files = new Map([
    ["package.json", "{}\n"],
    ["src/shared.ts", "a\nb\nc\n"],
  ]);
  const worktrees = createMemoryWorktrees(user);
  const dep: Department = {
    store,
    chart,
    ownership,
    env: workflowEnvFor(chart, ownership),
    runSeat: (async () => {
      throw new Error("no seat sessions in the soak");
    }) as never,
    worktrees,
    verifier: createPredicateVerifier("npm test", () => true),
    lander: createMemoryLander(user, createMemoryIde(USER_ROOT, user)),
    now,
    log: () => {},
    queue: { batchSize: 4 },
  };
  return { dep, user, worktrees };
}

type Setup = ReturnType<typeof setup>;

async function prepare(h: Setup, n: number): Promise<void> {
  const ticket: Ticket = {
    schemaVersion: 1,
    id: `KX-${n}`,
    type: "feature",
    title: `Soak ticket ${n}`,
    description: `Ticket ${n} of the soak.`,
    acceptance: [{ id: "ac-1", text: "lands", met: false }],
    scope: ["src/**"],
    priority: (["P1", "P2", "P3"] as const)[n % 3],
    risk: "L1",
    estimate: 1,
    state: "queued",
    reporter: "product-manager",
    assignee: n % 2 ? "engineer-1" : "engineer-2",
    deps: n % 10 === 0 && n > 1 ? [`KX-${n - 1}`] : [],
    createdAt: now(),
    updatedAt: now(),
  };
  await store.put("ticket", ticket, { actor: "product-manager", reason: "soak" });
  const wt = await h.worktrees.open(ticket);
  const files = h.worktrees.trees.get(ticket.id)!.files;
  const author = ticket.assignee!;
  // A first head that is superseded (its patch file becomes an orphan).
  files.set(`src/t${n}.ts`, `export const draft${n} = 0;\n`);
  await upsertChangeRequest(h.dep, { ticket, author, worktree: wt, change: await h.worktrees.capture(wt), actor: author });
  files.set(`src/t${n}.ts`, `export const t${n} = ${n};\n`);
  if (CONFLICTING.has(n) || n === 7 || n === 120) {
    files.set("src/shared.ts", `a\nb from ${n}\nc\n`);
  }
  const cr = await upsertChangeRequest(h.dep, {
    ticket,
    author,
    worktree: wt,
    change: await h.worktrees.capture(wt),
    oracle: { kind: "test", passed: true, command: "npm test" },
    actor: author,
  });
  await store.put(
    "review",
    { schemaVersion: 1, id: await store.nextId("review"), changeRequestId: cr.id, diffHash: cr.headDiffHash, reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: now() },
    { actor: "tech-lead", reason: "soak" },
  );
  await store.put(
    "testReport",
    {
      schemaVersion: 1,
      id: await store.nextId("testReport"),
      ticketId: ticket.id,
      changeRequestId: cr.id,
      diffHash: cr.headDiffHash,
      seat: "qa",
      runs: [{ command: "npm test", oracle: { kind: "test", passed: true, command: "npm test" } }],
      newTests: [],
      createdAt: now(),
    },
    { actor: "qa", reason: "soak" },
  );
}

/** One lane: land through the queue; a landed ticket is closed (acceptance is not under test here). */
function laneDriver(h: Setup) {
  return async (dep: Department, ticketId: string) => {
    const r = await enqueueLand(dep, ticketId);
    if (r.outcome === "landed") {
      const t = (await store.get("ticket", ticketId))!;
      await store.put("ticket", { ...t, state: "done", updatedAt: now() }, { actor: "product-manager", reason: "soak accept" });
      await h.worktrees.release(ticketId);
    }
    const t = (await store.get("ticket", ticketId))!;
    return { id: ticketId, state: t.state, stages: ["land"] };
  };
}

describe("ORG-123 soak", () => {
  it("200 tickets: flat store after GC, p95 tick < 5 ms, no leaked worktrees", async () => {
    const h = setup();
    const ticks: number[] = [];
    const growth: number[] = [];
    let bytes = orgStoreBytes(store.info.path);
    for (const [from, to] of [
      [1, N / 2],
      [N / 2 + 1, N],
    ]) {
      for (let n = from; n <= to; n++) {
        await prepare(h, n);
      }
      const ids = Array.from({ length: to - from + 1 }, (_, i) => `KX-${from + i}`);
      const result = await dispatchTickets(h.dep, ids, { drive: laneDriver(h) as never, pool: new PriorityGate({ capacity: 64 }) });
      ticks.push(...result.stats.tickMs);
      const gc = await gcDepartment(h.dep);
      expect(gc.freePages).toBe(0);
      // Each ticket's superseded head was an orphan patch.
      expect(gc.patches.length).toBe(to - from + 1);
      const after = orgStoreBytes(store.info.path);
      growth.push(after - bytes);
      bytes = after;
      // GC again changes nothing: flat.
      const again = await gcDepartment(h.dep);
      expect(again.patches).toEqual([]);
      expect(orgStoreBytes(store.info.path)).toBe(after);
    }

    const tickets = (await store.list("ticket")).rows;
    const done = tickets.filter((t) => t.state === "done");
    const bounced = tickets.filter((t) => t.state === "in_progress").map((t) => t.id).sort();
    // KX-41 and KX-97 lose to KX-7; of KX-120 / KX-151, whichever lane reaches the queue second loses.
    expect(bounced.filter((id) => id !== "KX-120" && id !== "KX-151")).toEqual(["KX-41", "KX-97"]);
    expect(bounced.filter((id) => id === "KX-120" || id === "KX-151")).toHaveLength(1);
    expect(done).toHaveLength(N - bounced.length);
    expect(mergeQueueStats(h.dep).history).toHaveLength(N);

    // No leaked worktrees: only the bounced tickets (still in flight) keep one.
    expect([...h.worktrees.trees.keys()].sort()).toEqual(bounced);

    // The second half costs no more than the first (linear, no bloat), and a ticket costs < 64 KiB.
    expect(growth[1]).toBeLessThanOrEqual(growth[0] * 1.25 + 64 * 1024);
    expect(bytes / N).toBeLessThan(64 * 1024);

    const sorted = [...ticks].sort((a, b) => a - b);
    const p95 = sorted[Math.floor(sorted.length * 0.95)] ?? 0;
    expect(sorted.length).toBeGreaterThan(N);
    expect(p95).toBeLessThan(5);

    // The integrity check still passes over the whole log.
    expect((await store.verify()).ok).toBe(true);
  }, 180_000);
});
