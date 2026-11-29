import { describe, expect, it } from "vitest";

import { globalWorkPool, PriorityGate, resetGlobalWorkPool, WORK_RANK_INTERACTIVE } from "./workPool";
import { MAX_SUBAGENT_CONCURRENCY } from "./scheduler";

const flush = () => new Promise((r) => setImmediate(r));

describe("PriorityGate (ORG-060)", () => {
  it("caps in-flight permits and releases idempotently", async () => {
    const gate = new PriorityGate({ capacity: 2 });
    const a = await gate.acquire({ kind: "seat", rank: 0 });
    const b = await gate.acquire({ kind: "seat", rank: 0 });
    let third = false;
    const c = gate.acquire({ kind: "seat", rank: 0 }).then((r) => ((third = true), r));
    await flush();
    expect(third).toBe(false);
    expect(gate.stats()).toMatchObject({ inFlight: 2, waiting: 1 });
    a();
    a(); // second call is a no-op
    (await c)();
    expect(third).toBe(true);
    b();
    expect(gate.stats()).toMatchObject({ inFlight: 0, waiting: 0, granted: 3 });
  });

  it("grants by rank, then key, then arrival", async () => {
    const gate = new PriorityGate({ capacity: 1, agingGrants: 100 });
    const hold = await gate.acquire({ kind: "seat", rank: 0 });
    const order: string[] = [];
    const ask = (label: string, rank: number, key?: number[]) =>
      gate.acquire({ kind: "seat", rank, key, label }).then((release) => {
        order.push(label);
        release();
      });
    const all = [ask("p3", 3), ask("p1-late", 1, [5]), ask("p1-early", 1, [2]), ask("p1-tie-b", 1, [2]), ask("chat", WORK_RANK_INTERACTIVE)];
    hold();
    await Promise.all(all);
    expect(order).toEqual(["chat", "p1-early", "p1-tie-b", "p1-late", "p3"]);
  });

  it("ages waiters so low priority work is not starved", async () => {
    const gate = new PriorityGate({ capacity: 1, agingGrants: 2 });
    let hold = await gate.acquire({ kind: "seat", rank: 0 });
    const order: string[] = [];
    void gate.acquire({ kind: "seat", rank: 2, label: "low" }).then((r) => {
      order.push("low");
      r();
    });
    // A stream of P0 requests, each arriving while the gate is busy.
    for (let i = 0; i < 6; i++) {
      const next = gate.acquire({ kind: "seat", rank: 0, label: `hi${i}` });
      hold();
      hold = await next;
      order.push(`hi${i}`);
    }
    hold();
    await flush();
    // Two grants passed per rank level: low is served after hi3, not last.
    expect(order.indexOf("low")).toBeLessThan(order.indexOf("hi5"));
    expect(order).toContain("low");
  });

  it("drops a waiter whose signal aborts, and refuses an aborted request", async () => {
    const gate = new PriorityGate({ capacity: 1 });
    const hold = await gate.acquire({ kind: "seat", rank: 0 });
    const controller = new AbortController();
    const waiting = gate.acquire({ kind: "seat", rank: 0, signal: controller.signal });
    controller.abort();
    await expect(waiting).rejects.toMatchObject({ name: "AbortError" });
    expect(gate.stats().waiting).toBe(0);
    await expect(gate.acquire({ kind: "seat", rank: 0, signal: controller.signal })).rejects.toThrow(/stopped/);
    hold();
    expect(gate.stats().inFlight).toBe(0);
  });

  it("holds background work to its sub-cap without blocking other kinds", async () => {
    const gate = new PriorityGate({ capacity: 4, backgroundCap: 1 });
    const bg1 = await gate.acquire({ kind: "background", rank: 0 });
    let bg2Granted = false;
    const bg2 = gate.acquire({ kind: "background", rank: 0 }).then((r) => ((bg2Granted = true), r));
    const seat = await gate.acquire({ kind: "seat", rank: 3 });
    await flush();
    expect(bg2Granted).toBe(false);
    expect(gate.stats().byKind).toMatchObject({ background: 1, seat: 1 });
    bg1();
    (await bg2)();
    seat();
  });

  it("run() releases on throw", async () => {
    const gate = new PriorityGate({ capacity: 1 });
    await expect(gate.run({ kind: "task", rank: 0 }, async () => Promise.reject(new Error("boom")))).rejects.toThrow("boom");
    expect(gate.stats().inFlight).toBe(0);
  });

  it("the process pool is one shared budget of MAX_SUBAGENT_CONCURRENCY", () => {
    resetGlobalWorkPool();
    expect(globalWorkPool()).toBe(globalWorkPool());
    expect(globalWorkPool().stats().capacity).toBe(MAX_SUBAGENT_CONCURRENCY);
    resetGlobalWorkPool();
  });
});
