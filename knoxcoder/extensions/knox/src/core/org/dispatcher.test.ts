import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { createMemoryWorktrees } from "../eval/org/fixtures";
import { PriorityGate } from "../tools/subagent/workPool";
import { workflowEnvFor, type Department, type SeatRunRequest } from "./department";
import { criticalPathLengths, dispatchTickets, ticketOrder, compareOrder } from "./dispatcher";
import { KILLED, type TicketRun } from "./driveTicket";
import { buildOrgChart } from "./orgChart";
import type { SeatOutputName } from "./outputs";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket, TicketState } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;

function ticket(n: number, over: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1,
    id: `KX-${n}`,
    type: "feature",
    title: `Ticket ${n}`,
    description: "d",
    acceptance: [{ id: "ac-1", text: "it works", met: false }],
    scope: [`src/t${n}/**`],
    priority: "P2",
    risk: "L1",
    estimate: 2,
    state: "ready",
    reporter: "product-manager",
    assignee: "engineer-1",
    deps: [],
    createdAt: T + n,
    updatedAt: T + n,
    ...over,
  };
}

interface Probe {
  dep: Department;
  /** Seat sessions in flight right now, and the most seen. */
  inFlight: () => number;
  peak: () => number;
  started: string[];
  /** Resolve every waiting session. */
  releaseAll: () => void;
  /** Sessions wait for a manual release when true. */
  hold: boolean;
}

async function department(seatRunner?: (req: SeatRunRequest<SeatOutputName>) => Promise<unknown>): Promise<Probe> {
  const built = buildOrgChart(
    {
      version: 1,
      teams: [{ id: "core", name: "Core", lead: "tech-lead", owns: ["src/**"] }],
      seats: [
        { charter: "head-of-engineering" },
        { charter: "product-manager" },
        { charter: "engineering-manager" },
        { charter: "tech-lead", team: "core" },
        { id: "engineer", charter: "engineer", count: 4, team: "core" },
        { charter: "qa" },
        { charter: "release" },
      ],
    } as never,
    loadBuiltinCharters(),
    { preset: "standard" },
  );
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  let now = 0;
  let peak = 0;
  const waiters: (() => void)[] = [];
  const probe: Probe = {
    dep: undefined as never,
    inFlight: () => now,
    peak: () => peak,
    started: [],
    releaseAll: () => waiters.splice(0).forEach((w) => w()),
    hold: false,
  };
  probe.dep = {
    store,
    chart: built.chart,
    ownership,
    env: workflowEnvFor(built.chart, ownership),
    runSeat: (async (req: SeatRunRequest<SeatOutputName>) => {
      now++;
      peak = Math.max(peak, now);
      probe.started.push(`${req.seatId}:${req.ticket?.id ?? "-"}`);
      try {
        if (seatRunner) {
          return await seatRunner(req);
        }
        if (probe.hold) {
          await new Promise<void>((r) => waiters.push(r));
        } else {
          await new Promise((r) => setImmediate(r));
        }
        return { ok: true, output: {}, ledgerId: undefined };
      } finally {
        now--;
      }
    }) as Department["runSeat"],
    worktrees: createMemoryWorktrees(new Map([["src/a.ts", "a\n"]])),
    verifier: { verify: async () => ({ output: "" }) },
    lander: {} as never,
    now: () => T + 10_000,
    log: () => {},
  };
  return probe;
}

/** A fake lane: one seat session, then the ticket ends in `final(id)`. */
function fakeDrive(final: (id: string) => TicketState = () => "done", order?: string[]) {
  return async (dep: Department, id: string): Promise<TicketRun> => {
    const t = (await dep.store.get("ticket", id))!;
    order?.push(id);
    await dep.runSeat({ seatId: t.assignee!, task: "work", output: "change_request", ticket: t });
    const state = final(id);
    await dep.store.put("ticket", { ...t, state, ...(state === "blocked" ? { blockedBy: [{ kind: "decision", id: "DR-1" }] } : {}) }, { actor: "release", reason: "test" });
    return { id, state, stages: ["engineer"] };
  };
}

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-dispatch-"));
  store = await openOrgStore({ workspaceDir: "/ws/dispatch", globalDir: tmp, now: () => T });
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

async function put(...tickets: Ticket[]) {
  for (const t of tickets) {
    await store.put("ticket", t, { actor: "product-manager", reason: "test" });
  }
}

describe("ordering (ORG-060)", () => {
  it("measures the critical path through dependents", () => {
    const a = ticket(1);
    const b = ticket(2, { deps: ["KX-1"] });
    const c = ticket(3, { deps: ["KX-2"] });
    const d = ticket(4);
    const cp = criticalPathLengths([a, b, c, d]);
    expect([cp.get("KX-1"), cp.get("KX-2"), cp.get("KX-3"), cp.get("KX-4")]).toEqual([3, 2, 1, 1]);
  });

  it("orders by priority, then critical path, then age", () => {
    const cp = new Map([
      ["KX-1", 1],
      ["KX-2", 3],
      ["KX-3", 1],
    ]);
    const sorted = [ticket(1), ticket(2), ticket(3, { priority: "P0" })].sort((x, y) =>
      compareOrder(ticketOrder(x, cp), ticketOrder(y, cp)),
    );
    expect(sorted.map((t) => t.id)).toEqual(["KX-3", "KX-2", "KX-1"]);
  });
});

describe("dispatchTickets (ORG-060)", () => {
  it("runs independent tickets in parallel within seatsInFlight", async () => {
    await put(...[1, 2, 3, 4].map((n) => ticket(n, { assignee: `engineer-${n}` })));
    const p = await department();
    const pool = new PriorityGate({ capacity: 8 });
    const r = await dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3", "KX-4"], {
      drive: fakeDrive(),
      headcount: { seatsInFlight: 2, worktrees: 6 },
      pool,
    });
    expect(r.runs.map((x) => [x.id, x.state])).toEqual([
      ["KX-1", "done"],
      ["KX-2", "done"],
      ["KX-3", "done"],
      ["KX-4", "done"],
    ]);
    expect(p.peak()).toBe(2);
    expect(r.stats.peakSeats).toBe(2);
    expect(r.stats.peakLanes).toBe(4);
    expect(pool.stats().inFlight).toBe(0);
  });

  it("never runs two sessions on one seat at once", async () => {
    await put(ticket(1), ticket(2), ticket(3));
    const p = await department();
    const r = await dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3"], {
      drive: fakeDrive(),
      headcount: { seatsInFlight: 3, worktrees: 6 },
      pool: new PriorityGate({ capacity: 8 }),
    });
    expect(r.runs.every((x) => x.state === "done")).toBe(true);
    expect(p.peak()).toBe(1);
  });

  it("shares the global pool: chat work holding permits squeezes the department", async () => {
    await put(...[1, 2, 3].map((n) => ticket(n, { assignee: `engineer-${n}` })));
    const p = await department();
    const pool = new PriorityGate({ capacity: 2 });
    const chat = await pool.acquire({ kind: "task", rank: -1 });
    const run = dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3"], {
      drive: fakeDrive(),
      headcount: { seatsInFlight: 3, worktrees: 6 },
      pool,
    });
    const r = await run.finally(chat);
    expect(r.runs).toHaveLength(3);
    expect(p.peak()).toBe(1);
  });

  it("admits lanes by priority and critical path when worktrees are scarce", async () => {
    await put(
      ticket(1, { priority: "P3", assignee: "engineer-1" }),
      ticket(2, { assignee: "engineer-2" }),
      ticket(3, { assignee: "engineer-3" }),
      ticket(4, { deps: ["KX-3"], assignee: "engineer-4" }),
      ticket(5, { priority: "P0", assignee: "engineer-1" }),
    );
    const order: string[] = [];
    const p = await department();
    await dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3", "KX-4", "KX-5"], {
      drive: fakeDrive(undefined, order),
      headcount: { seatsInFlight: 1, worktrees: 1 },
      pool: new PriorityGate({ capacity: 8 }),
    });
    // P0 first; KX-3 (it unblocks KX-4) before the older KX-2; P3 last.
    expect(order).toEqual(["KX-5", "KX-3", "KX-2", "KX-4", "KX-1"]);
  });

  it("waits for a dependency to land, and skips work behind a stopped one", async () => {
    await put(
      ticket(1, { assignee: "engineer-1" }),
      ticket(2, { deps: ["KX-1"], assignee: "engineer-2" }),
      ticket(3, { assignee: "engineer-3" }),
      ticket(4, { deps: ["KX-3"], assignee: "engineer-4" }),
      ticket(5, { deps: ["KX-4"], assignee: "engineer-1" }),
    );
    const order: string[] = [];
    const p = await department();
    const r = await dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3", "KX-4", "KX-5"], {
      drive: fakeDrive((id) => (id === "KX-3" ? "escalated" : "done"), order),
      headcount: { seatsInFlight: 4, worktrees: 6 },
      pool: new PriorityGate({ capacity: 8 }),
    });
    expect(order.indexOf("KX-2")).toBeGreaterThan(order.indexOf("KX-1"));
    expect(order).not.toContain("KX-4");
    expect(r.skipped).toEqual([
      { id: "KX-4", reason: "dependency KX-3 is escalated" },
      { id: "KX-5", reason: "dependency KX-4 was not started" },
    ]);
    expect(r.runs.map((x) => x.id)).toEqual(["KX-1", "KX-2", "KX-3"]);
  });

  it("does not start a ticket whose dependency is outside the run and not landed", async () => {
    await put(ticket(1, { state: "triaged" }), ticket(2, { deps: ["KX-1"] }));
    const p = await department();
    const r = await dispatchTickets(p.dep, ["KX-2"], { drive: fakeDrive(), pool: new PriorityGate({ capacity: 8 }) });
    expect(r.runs).toEqual([]);
    expect(r.skipped).toEqual([{ id: "KX-2", reason: "dependencies never landed" }]);
  });

  it("keeps a lane failure inside the lane", async () => {
    await put(ticket(1, { assignee: "engineer-1" }), ticket(2, { assignee: "engineer-2" }));
    const p = await department();
    const r = await dispatchTickets(p.dep, ["KX-1", "KX-2"], {
      drive: async (dep, id) => {
        if (id === "KX-1") {
          throw new Error("store exploded");
        }
        return fakeDrive()(dep, id);
      },
      pool: new PriorityGate({ capacity: 8 }),
    });
    expect(r.runs).toEqual([
      { id: "KX-1", state: "ready", stages: [], stopped: "store exploded" },
      { id: "KX-2", state: "done", stages: ["engineer"] },
    ]);
  });

  it("runs tickets with overlapping scopes one after the other (ORG-063)", async () => {
    await put(
      ticket(1, { scope: ["src/shared/**"], assignee: "engineer-1" }),
      ticket(2, { scope: ["src/shared/util.ts"], assignee: "engineer-2" }),
      ticket(3, { scope: ["docs/**"], assignee: "engineer-3" }),
    );
    const p = await department();
    const events: string[] = [];
    const r = await dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3"], {
      drive: fakeDrive(),
      headcount: { seatsInFlight: 3, worktrees: 6 },
      pool: new PriorityGate({ capacity: 8 }),
      onEvent: (e) => {
        if (e.kind === "admitted" || e.kind === "deferred" || e.kind === "finished") {
          events.push(`${e.kind} ${e.ticketId}`);
        }
      },
    });
    expect(r.runs.every((x) => x.state === "done")).toBe(true);
    // KX-2 waits for KX-1's lane; KX-3 (disjoint) runs alongside KX-1.
    expect(events.slice(0, 3)).toEqual(["admitted KX-1", "deferred KX-2", "admitted KX-3"]);
    expect(events.indexOf("admitted KX-2")).toBeGreaterThan(events.indexOf("finished KX-1"));
    expect(r.stats.peakLanes).toBe(2);
  });

  it("kill: stops lanes without escalating and writes a Handoff from the record", async () => {
    await put(ticket(1, { assignee: "engineer-1" }), ticket(2, { assignee: "engineer-2" }), ticket(3, { deps: ["KX-1"], assignee: "engineer-3" }));
    const controller = new AbortController();
    const p = await department(
      (req) =>
        new Promise((_, reject) => {
          // The seat loop honours the abort signal like any agent loop.
          controller.signal.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
          if (p.started.length === 2) {
            setImmediate(() => controller.abort());
          }
          void req;
        }),
    );
    const pool = new PriorityGate({ capacity: 8 });
    const r = await dispatchTickets(p.dep, ["KX-1", "KX-2", "KX-3"], { signal: controller.signal, pool });
    expect(r.runs.map((x) => [x.id, x.state, x.stopped])).toEqual([
      ["KX-1", "in_progress", KILLED],
      ["KX-2", "in_progress", KILLED],
    ]);
    expect(r.skipped).toEqual([{ id: "KX-3", reason: KILLED }]);
    expect(r.handoffs.map((h) => [h.ticketId, h.from, h.reason])).toEqual([
      ["KX-1", "engineer-1", "killed"],
      ["KX-2", "engineer-2", "killed"],
    ]);
    expect(r.handoffs[0].stateOfWork).toContain("KX-1 \"Ticket 1\" is in_progress (stopped: killed).");
    expect(r.handoffs[0].stateOfWork).toContain("No change request yet.");
    expect(r.handoffs[0].nextStep).toMatch(/Continue in the ticket worktree/);
    // Nothing escalated; nothing left holding a permit.
    const states = await Promise.all(["KX-1", "KX-2"].map(async (id) => (await store.get("ticket", id))!.state));
    expect(states).toEqual(["in_progress", "in_progress"]);
    expect(pool.stats()).toMatchObject({ inFlight: 0, waiting: 0 });
    expect((await store.list("handoff")).rows).toHaveLength(2);
  });
});
