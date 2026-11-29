import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { applyCeoAction, type BoardContext } from "./board";
import { contractPaths, fileContractTicket, fileEpicContracts } from "./contracts";
import { workflowEnvFor } from "./department";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Rfc, Ticket } from "./types";
import { transitionTicket } from "./workflow";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let ctx: BoardContext & { now: () => number; log: (l: string) => void };

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-contract-"));
  let clock = T;
  store = await openOrgStore({ workspaceDir: "/ws/contract", globalDir: tmp, now: () => ++clock });
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  ctx = { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now: () => ++clock, log: () => {} };
  await store.put(
    "epic",
    { schemaVersion: 1, id: "EP-1", title: "Plugin API", intent: "Add a plugin API", state: "open", createdAt: T, updatedAt: T },
    { actor: "head-of-engineering" },
  );
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

function ticket(n: number, over: Partial<Ticket> = {}): Ticket {
  return {
    schemaVersion: 1,
    id: `KX-${n}`,
    epicId: "EP-1",
    type: "feature",
    title: `Ticket ${n}`,
    description: "d",
    acceptance: [{ id: "ac-1", text: "works", met: false }],
    scope: [`src/plugins/p${n}/**`],
    priority: "P1",
    risk: "L2",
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

function rfc(over: Partial<Rfc> = {}): Rfc {
  return {
    schemaVersion: 1,
    id: "RFC-1",
    epicId: "EP-1",
    title: "Plugin host interface",
    author: "architect",
    risk: "L2",
    problem: "Plugins need a host API",
    options: [{ title: "Typed host", summary: "A typed host object" }],
    decision: "Typed host object",
    interfaces: [
      "src/plugins/host.ts: export interface PluginHost { register(p: Plugin): void }",
      "`src/plugins/types.ts` export type Plugin = { name: string }",
      "export function unrelatedSignature(): void",
    ],
    state: "approved",
    approvals: [{ seat: "tech-lead", at: T }, { seat: "head-of-engineering", at: T }],
    createdAt: T,
    updatedAt: T,
    ...over,
  } as Rfc;
}

describe("contractPaths (ORG-064)", () => {
  it("takes the leading path of each interface entry and skips bare signatures", () => {
    expect(contractPaths(rfc())).toEqual(["src/plugins/host.ts", "src/plugins/types.ts"]);
    expect(contractPaths({ interfaces: ["../escape.ts: x", "/abs/x.ts: y", "types.d.ts: z"] })).toEqual(["types.d.ts"]);
    expect(contractPaths({})).toEqual([]);
  });
});

describe("fileContractTicket (ORG-064)", () => {
  it("needs an architect-approved RFC with interface files", async () => {
    expect((await fileContractTicket(ctx, rfc({ approvals: [{ seat: "head-of-engineering", at: T }] }))).skipped).toMatch(/not approved/);
    expect((await fileContractTicket(ctx, rfc({ interfaces: ["export type X = 1"], approvals: [{ seat: "architect-2", at: T }] }))).skipped).toBeDefined();
  });

  it("files a ready contract ticket for the architect and makes not-started tickets wait for it", async () => {
    await store.put("ticket", ticket(1), { actor: "product-manager" });
    await store.put("ticket", ticket(2, { state: "triaged" }), { actor: "product-manager" });
    await store.put("ticket", ticket(3, { state: "in_progress" }), { actor: "engineer-1" });
    await store.put("ticket", ticket(4, { epicId: undefined }), { actor: "product-manager" });
    const approved = rfc({ approvals: [{ seat: "architect", at: T }] });
    // The author cannot approve; use a different architect-role seat id via the env.
    const env = { ...ctx.env, roleOf: (s: string) => (s === "arch-2" ? ("architect" as const) : ctx.env.roleOf(s)) };
    const r = await fileContractTicket({ ...ctx, env }, { ...approved, author: "head-of-engineering", approvals: [{ seat: "arch-2", at: T }] });
    expect(r.skipped).toBeUndefined();
    expect(r.ticket).toMatchObject({
      id: "KX-5",
      type: "contract",
      state: "ready",
      assignee: "architect",
      scope: ["src/plugins/host.ts", "src/plugins/types.ts"],
      priority: "P1",
      risk: "L2",
    });
    expect(r.ticket!.acceptance.map((a) => a.text)).toEqual([
      "src/plugins/host.ts declares the interfaces RFC-1 lists for it",
      "src/plugins/types.ts declares the interfaces RFC-1 lists for it",
      "the tree builds and verifies with the stubs in place",
    ]);
    // In-progress work and other epics are left alone.
    expect(r.dependents).toEqual(["KX-1", "KX-2"]);
    expect((await store.get("ticket", "KX-1"))!.deps).toEqual(["KX-5"]);
    expect((await store.get("ticket", "KX-3"))!.deps).toEqual([]);
    expect((await store.get("ticket", "KX-4"))!.deps).toEqual([]);

    // Idempotent.
    const again = await fileContractTicket({ ...ctx, env }, { ...approved, author: "head-of-engineering", approvals: [{ seat: "arch-2", at: T }] });
    expect(again).toMatchObject({ existing: true, dependents: [] });
    expect((await store.list("ticket")).rows.filter((t) => t.type === "contract")).toHaveLength(1);
  });

  it("the architect works only its own contract ticket; dependents start after it lands", async () => {
    await store.put("ticket", ticket(1), { actor: "product-manager" });
    await store.put("rfc", { ...rfc(), author: "tech-lead", approvals: [{ seat: "architect", at: T }] }, { actor: "architect" });
    const [r] = await fileEpicContracts(ctx, "EP-1");
    const contract = r.ticket!;
    const architect = { seat: "architect", role: "architect" as const };
    // Not on a feature ticket.
    await expect(transitionTicket(store, ctx.env, { ticketId: "KX-1", to: "in_progress", actor: architect })).rejects.toThrow();
    // KX-1 waits for the stubs.
    await expect(
      transitionTicket(store, ctx.env, { ticketId: "KX-1", to: "in_progress", actor: { seat: "engineer-1", role: "engineer" } }),
    ).rejects.toThrow(/waiting on KX-2/);
    expect((await transitionTicket(store, ctx.env, { ticketId: contract.id, to: "in_progress", actor: architect })).state).toBe("in_progress");
  });

  it("files the contract when the CEO approval completes an L3 ADR", async () => {
    await store.put("ticket", ticket(1, { state: "needs_design", risk: "L3" }), { actor: "product-manager" });
    // Architect-approved, but an L3 ADR also needs the CEO.
    await store.put("rfc", { ...rfc({ risk: "L3" }), author: "tech-lead", approvals: [{ seat: "architect", at: T }] }, { actor: "architect" });
    expect((await fileEpicContracts(ctx, "EP-1"))[0].skipped).toMatch(/not approved/);
    const r = await applyCeoAction(ctx, { action: "approveRfc", id: "RFC-1" } as never);
    expect(r).toMatchObject({ ok: true, changed: ["RFC-1", "KX-2", "KX-1"] });
    const contract = (await store.get("ticket", "KX-2"))!;
    expect(contract).toMatchObject({ type: "contract", risk: "L3", state: "ready" });
    expect((await store.get("ticket", "KX-1"))!.deps).toEqual(["KX-2"]);
  });
});
