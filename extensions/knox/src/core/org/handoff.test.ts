import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { ChatMessage, ToolExtras } from "..";
import type { AgentLoopOptions, AgentLoopResult } from "../agent/loop";
import { createScriptedLlm } from "../eval/harness";
import { createSeatRunner, workflowEnvFor } from "./department";
import { carriedHandoff, sessionHandoffReason } from "./handoff";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { Ticket } from "./types";

const T = 1_764_000_000_000;
let tmp: string;
let store: OrgStore;
let clock = T;
const now = () => ++clock;

const TICKET: Ticket = {
  schemaVersion: 1,
  id: "KX-1",
  type: "feature",
  title: "Add --verbose",
  description: "d",
  acceptance: [{ id: "ac-1", text: "works", met: false }],
  scope: ["src/**"],
  priority: "P2",
  risk: "L1",
  estimate: 2,
  state: "in_progress",
  reporter: "product-manager",
  assignee: "engineer-1",
  deps: [],
  createdAt: T,
  updatedAt: T,
};

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-handoff-"));
  store = await openOrgStore({ workspaceDir: "/ws/handoff", globalDir: tmp, now });
  await store.put("ticket", TICKET, { actor: "product-manager" });
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("sessionHandoffReason (ORG-066)", () => {
  const r = (stoppedReason: string, tokens = 0, compactions = 0, ok = true) => ({
    stoppedReason,
    usage: { tokensIn: tokens, tokensOut: 0 },
    compactions,
    ok,
  });
  it("hands off on doom loop, max steps, 80% budget, and compaction pressure", () => {
    expect(sessionHandoffReason(r("doom_loop"), 1000)).toBe("doom_loop");
    expect(sessionHandoffReason(r("max_steps"), 1000)).toBe("max_steps");
    expect(sessionHandoffReason(r("completed", 800), 1000)).toBe("budget");
    expect(sessionHandoffReason(r("completed", 799), 1000)).toBeUndefined();
    expect(sessionHandoffReason(r("completed", 0, 2), undefined)).toBe("compaction");
    expect(sessionHandoffReason(r("completed", 0, 1, false), undefined)).toBe("compaction");
    expect(sessionHandoffReason(r("completed", 0, 1, true), undefined)).toBeUndefined();
    expect(sessionHandoffReason(r("completed", 5_000_000), undefined)).toBeUndefined();
  });
});

describe("shift handoff through the seat runner (ORG-066)", () => {
  it("writes a Handoff when a session runs out of steps, and the next session starts from it", async () => {
    const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
    if (!built.ok) {
      throw new Error("chart");
    }
    const ownership = OwnershipMap.fromChart(built.chart);
    const prompts: ChatMessage[][] = [];
    let call = 0;
    const runner = createSeatRunner({
      chart: built.chart,
      store,
      env: workflowEnvFor(built.chart, ownership),
      catalog: [],
      now,
      extrasFor: () => ({ llm: createScriptedLlm([]), ide: {} }) as unknown as ToolExtras,
      runLoop: async (o: AgentLoopOptions): Promise<AgentLoopResult> => {
        prompts.push([...o.messages]);
        call++;
        o.onStep?.({ step: 1, toolCalls: [{ name: "builtin_edit_file" }], results: [] } as never);
        const content = call === 1 ? '{"summary":"half way: parser done, help text left"}' : '{"summary":"done"}';
        return {
          stoppedReason: call === 1 ? "max_steps" : "completed",
          steps: call === 1 ? 40 : 3,
          summary: "",
          messages: [...o.messages, { role: "assistant", content }],
        };
      },
    });
    const first = await runner({ seatId: "engineer-1", task: "Implement", output: "change_request", ticket: TICKET });
    expect(first.stoppedReason).toBe("max_steps");
    const [handoff] = (await store.list("handoff")).rows;
    expect(handoff).toMatchObject({ ticketId: "KX-1", from: "engineer-1", reason: "max_steps" });
    expect(handoff.stateOfWork).toContain("Last activity: 40 steps (change_request); last tools: builtin_edit_file");
    expect(await carriedHandoff(store, "KX-1", "engineer-1")).toMatchObject({ id: handoff.id });
    // Other seats do not inherit it.
    expect(await carriedHandoff(store, "KX-1", "tech-lead")).toBeUndefined();

    await runner({ seatId: "engineer-1", task: "Continue", output: "change_request", ticket: TICKET });
    const data = String(prompts[1][1].content);
    expect(data).toContain(handoff.stateOfWork.split("\n")[0]);
    expect(data).toContain(handoff.nextStep);
    // Once a later session ran, the old Handoff is no longer carried.
    expect(await carriedHandoff(store, "KX-1", "engineer-1")).toBeUndefined();
    expect((await store.list("handoff")).rows).toHaveLength(1);
  });
});
