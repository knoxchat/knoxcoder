import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { applyCeoAction, type BoardContext } from "./board";
import { workflowEnvFor } from "./department";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { epicsToContinue } from "./resume";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Rfc, Ticket } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let ctx: BoardContext;
const meta = { actor: "architect", reason: "test" };

const ticket = (over: Partial<Ticket> = {}): Ticket => ({
  schemaVersion: 1,
  id: "KX-1",
  epicId: "EP-1",
  type: "chore",
  title: "bump",
  description: "",
  acceptance: [{ id: "ac-1", text: "bumped", met: false }],
  scope: ["package.json"],
  priority: "P2",
  risk: "L3",
  state: "design_review",
  reporter: "product-manager",
  assignee: "engineer-1",
  estimate: 2,
  deps: [],
  createdAt: T,
  updatedAt: T,
  ...over,
});

const rfc = (over: Partial<Rfc> = {}): Rfc => ({
  schemaVersion: 1,
  id: "RFC-1",
  epicId: "EP-1",
  ticketId: "KX-1",
  title: "design",
  author: "tech-lead",
  risk: "L3",
  problem: "p",
  options: [{ title: "a", summary: "a" }],
  decision: "a",
  state: "approved",
  approvals: [{ seat: "architect", at: T }],
  createdAt: T,
  updatedAt: T,
  ...over,
});

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-resume-"));
  store = await openOrgStore({ workspaceDir: "/ws/resume", globalDir: tmp, now: () => T });
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error("chart");
  }
  const ownership = OwnershipMap.fromChart(built.chart);
  ctx = { store, chart: built.chart, ownership, env: workflowEnvFor(built.chart, ownership), now: () => T + 1_000 };
  await store.put("epic", { schemaVersion: 1, id: "EP-1", title: "e", intent: "bump", state: "open", createdAt: T, updatedAt: T }, meta);
  await store.put("ticket", ticket(), meta);
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("epicsToContinue", () => {
  it("resumes the epic once the CEO's approval completes an L3 RFC", async () => {
    await store.put("rfc", rfc(), meta);
    const action = { action: "approveRfc" as const, id: "RFC-1" };
    const result = await applyCeoAction(ctx, action);
    expect(result.ok).toBe(true);
    expect(await epicsToContinue(ctx, action, result)).toEqual(["EP-1"]);
    // Approving again changes nothing, so nothing resumes.
    const again = await applyCeoAction(ctx, action);
    expect(await epicsToContinue(ctx, action, again)).toEqual([]);
  });

  it("does not resume while the Architect has not approved, or the epic is paused", async () => {
    await store.put("rfc", rfc({ state: "in_review", approvals: [] }), meta);
    const action = { action: "approveRfc" as const, id: "RFC-1" };
    expect(await epicsToContinue(ctx, action, await applyCeoAction(ctx, action))).toEqual([]);

    await store.put("rfc", rfc({ id: "RFC-2" }), meta);
    const e = (await store.get("epic", "EP-1"))!;
    await store.put("epic", { ...e, state: "paused" }, meta);
    const a2 = { action: "approveRfc" as const, id: "RFC-2" };
    expect(await epicsToContinue(ctx, a2, await applyCeoAction(ctx, a2))).toEqual([]);
    // Resuming the paused epic picks it up.
    const resume = { action: "resume" as const, epicId: "EP-1" };
    expect(await epicsToContinue(ctx, resume, await applyCeoAction(ctx, resume))).toEqual(["EP-1"]);
  });

  it("ignores epics with nothing that can move, and other actions", async () => {
    const t = (await store.get("ticket", "KX-1"))!;
    await store.put("ticket", { ...t, state: "escalated" }, meta);
    const resume = { action: "resume" as const, epicId: "EP-1" };
    expect(await epicsToContinue(ctx, resume, { ok: true, changed: ["EP-1"] })).toEqual([]);
    expect(await epicsToContinue(ctx, { action: "accept", ticketId: "KX-1" }, { ok: true, changed: ["KX-1"] })).toEqual([]);
    expect(await epicsToContinue(ctx, resume, { ok: false, changed: [], error: "x" })).toEqual([]);
  });
});
