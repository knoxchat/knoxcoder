import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { applyCeoAction, type BoardContext } from "./board";
import { workflowEnvFor } from "./department";
import { pauseDepartment, standDown } from "./killSwitch";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { ChangeRequest, Epic, Ticket, TicketState } from "./types";

const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
if (!built.ok) {
  throw new Error("chart");
}
const chart = built.chart;
const ownership = OwnershipMap.fromChart(chart);

let tmp: string;
let store: OrgStore;
let ctx: BoardContext;
let clock = 1_000;

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-kill-"));
  store = await openOrgStore({ workspaceDir: "/ws/kill", globalDir: tmp, now: () => ++clock });
  ctx = { store, chart, ownership, env: workflowEnvFor(chart, ownership), now: () => ++clock };
  const epic: Epic = { schemaVersion: 1, id: "EP-1", title: "e", intent: "i", state: "open", createdAt: 1, updatedAt: 1 };
  await store.put("epic", epic, { actor: "head-of-engineering" });
  const ticket = (n: number, state: TicketState): Ticket => ({
    schemaVersion: 1,
    id: `KX-${n}`,
    epicId: "EP-1",
    type: "feature",
    title: "t",
    description: "d",
    acceptance: [{ id: "ac-1", text: "a", met: false }],
    scope: ["src/**"],
    priority: "P2",
    risk: "L1",
    estimate: 1,
    state,
    reporter: "product-manager",
    assignee: "engineer-1",
    deps: [],
    createdAt: 1,
    updatedAt: 1,
  });
  await store.put("ticket", ticket(1, "in_review"), { actor: "engineer-1" });
  await store.put("ticket", ticket(2, "landing"), { actor: "release" });
  await store.put("ticket", ticket(3, "done"), { actor: "product-manager" });
  const cr: ChangeRequest = { schemaVersion: 1, id: "CR-1", ticketId: "KX-1", author: "engineer-1", branch: "b", worktree: "/w", baseCommit: "a".repeat(40), headDiffHash: "f".repeat(64), diffstat: { "src/a.ts": { added: 1, removed: 0 } }, oracles: [], state: "open", createdAt: 1, updatedAt: 1 };
  await store.put("changeRequest", cr, { actor: "engineer-1" });
});
afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("kill switch (ORG-106)", () => {
  it("pause stops every running seat and keeps the work", async () => {
    let aborted = 0;
    const r = await pauseDepartment(ctx, { abortRuns: () => void aborted++ });
    expect(r).toMatchObject({ ok: true, changed: ["EP-1"] });
    expect(aborted).toBe(1);
    expect((await store.get("ticket", "KX-1"))?.state).toBe("in_review");
    expect((await store.get("changeRequest", "CR-1"))?.state).toBe("open");
  });

  it("stand down needs a confirm, waits for runs, then discards in-flight work only", async () => {
    const order: string[] = [];
    const ports = {
      abortRuns: () => void order.push("abort"),
      waitForRuns: async () => void order.push("wait"),
      release: async (id: string) => void order.push(`release ${id}`),
    };
    expect(await standDown(ctx, ports, false)).toMatchObject({ ok: false });
    expect(order).toEqual([]);

    const r = await standDown(ctx, ports, true);
    expect(r).toMatchObject({ ok: true, discarded: ["KX-1"] });
    expect(order).toEqual(["abort", "wait", "release KX-1"]);
    expect((await store.get("epic", "EP-1"))?.state).toBe("paused");
    expect((await store.get("changeRequest", "CR-1"))?.state).toBe("abandoned");
    const kx1 = (await store.get("ticket", "KX-1"))!;
    expect(kx1.state).toBe("blocked");
    expect((await store.get("memo", kx1.blockedBy![0]))?.subject).toBe("Department stood down");
    // Mid-land and finished tickets are not touched.
    expect((await store.get("ticket", "KX-2"))?.state).toBe("landing");
    expect((await store.get("ticket", "KX-3"))?.state).toBe("done");
    // The CEO can bring it back.
    expect(await applyCeoAction(ctx, { action: "transition", ticketId: "KX-1", to: "ready" })).toMatchObject({ ok: true });
  });

  it("is not a board action (it needs the host)", async () => {
    expect(await applyCeoAction(ctx, { action: "standDown", confirm: true })).toMatchObject({ ok: false });
  });
});
