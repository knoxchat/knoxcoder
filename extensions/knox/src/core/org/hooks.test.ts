import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { HookRunner, type HookEvent, type HookPayload } from "../hooks/hooks";
import { attachOrgHooks, orgHookEventsFor, preLandHook, type OrgHookRunner } from "./hooks";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { ChangeRequest, DecisionRequest, Ticket } from "./types";

const ticket = (state: Ticket["state"]): Ticket => ({
  schemaVersion: 1,
  id: "KX-1",
  type: "feature",
  title: "t",
  description: "d",
  acceptance: [],
  scope: ["src/**"],
  priority: "P2",
  risk: "L2",
  state,
  reporter: "product-manager",
  deps: [],
  createdAt: 1,
  updatedAt: 1,
});

describe("org hook events (ORG-104)", () => {
  it("maps store puts to TicketTransition / PostLand / DecisionRequested / ReviewSubmitted", () => {
    expect(orgHookEventsFor({ kind: "ticket", row: ticket("ready"), before: ticket("ready"), actor: "em" })).toEqual([]);
    const landed = orgHookEventsFor({ kind: "ticket", row: ticket("landed"), before: ticket("landing"), actor: "release", reason: "key=AKIAABCDEFGHIJKLMNOP" });
    expect(landed.map((e) => [e.event, e.payload.match])).toEqual([
      ["TicketTransition", "landed"],
      ["PostLand", "L2"],
    ]);
    expect(landed[0].payload.org).toMatchObject({ ticketId: "KX-1", from: "landing", to: "landed", actor: "release" });
    expect(JSON.stringify(landed[0].payload)).not.toContain("AKIAABCDEFGHIJKLMNOP");
    const d = { id: "DR-1", from: "em", question: "q", options: [{ id: "approve" }, { id: "decline" }], blocking: [], effect: { kind: "budget.extend" } } as unknown as DecisionRequest;
    expect(orgHookEventsFor({ kind: "decision", row: d, actor: "em" }).map((e) => [e.event, e.payload.match])).toEqual([["DecisionRequested", "budget.extend"]]);
    expect(orgHookEventsFor({ kind: "decision", row: { ...d, state: "answered" }, before: d, actor: "ceo" })).toEqual([]);
    const review = { id: "RV-1", changeRequestId: "CR-1", diffHash: "h", reviewer: "tech-lead", verdict: "request_changes", findings: [{ severity: "blocker" }] };
    expect(orgHookEventsFor({ kind: "review", row: review, actor: "tech-lead" })[0]).toMatchObject({ event: "ReviewSubmitted", payload: { match: "request_changes", org: { blockers: 1 } } });
  });

  it("lets PreLand deny with exit 2, and never lets a notification deny", async () => {
    const config = { PreLand: [{ command: "ci.sh", matcher: "L2|L3" }], TicketTransition: [{ command: "notify.sh" }] };
    const seen: string[] = [];
    const runner = new HookRunner(config, {
      exec: async (command, stdin) => {
        seen.push(`${command} ${JSON.parse(stdin).event}`);
        return { code: 2, stdout: "", stderr: "CI is red", timedOut: false };
      },
    });
    const cr = { id: "CR-1", author: "engineer-1", headDiffHash: "h", patchPath: "/p" } as ChangeRequest;
    expect(await preLandHook(runner, ticket("queued"), cr, ["src/b.ts", "src/a.ts"])).toEqual({ denied: "CI is red (ci.sh)" });
    expect(await preLandHook(runner, { ...ticket("queued"), risk: "L1" }, cr, [])).toEqual({});
    expect((await runner.run("TicketTransition", { match: "ready" })).denied).toBeUndefined();
    expect(seen).toEqual(["ci.sh PreLand", "notify.sh TicketTransition"]);
    expect(await preLandHook(undefined, ticket("queued"), cr, [])).toEqual({});
  });
});

describe("attachOrgHooks (ORG-104)", () => {
  let tmp: string;
  let store: OrgStore;
  beforeEach(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-hooks-"));
    store = await openOrgStore({ workspaceDir: "/ws/hooks", globalDir: tmp, now: () => 1 });
  });
  afterEach(async () => {
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  });

  it("fires once per committed change, from any writer, and a throwing runner never breaks the write", async () => {
    const calls: [HookEvent, HookPayload][] = [];
    const runner: OrgHookRunner = { has: () => true, run: async (e, p) => (calls.push([e, p]), { additionalContext: [] }) };
    const detach = attachOrgHooks(store, runner);
    await store.put("ticket", ticket("ready"), { actor: "engineering-manager" });
    await store.put("ticket", ticket("ready"), { actor: "engineering-manager" }); // no change: no event
    await store.put("ticket", ticket("in_progress"), { actor: "engineer-1" });
    expect(calls.map(([e, p]) => `${e}:${p.match}`)).toEqual(["TicketTransition:ready", "TicketTransition:in_progress"]);
    detach();
    attachOrgHooks(store, { has: () => true, run: () => { throw new Error("boom"); } });
    await expect(store.put("ticket", ticket("in_review"), { actor: "engineer-1" })).resolves.toMatchObject({ state: "in_review" });
    expect(calls).toHaveLength(2);
  });
});
