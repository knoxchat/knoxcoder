import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { ToolExtras } from "..";
import { BuiltInToolNames } from "../tools/builtIn";
import { hasToolImplementation } from "../tools/callTool";
import { callTool } from "../tools/callTool";
import { orgTools } from "../tools/definitions/org";
import { allAvailableTools, allTools } from "../tools/index";
import { buildOrgChart } from "./orgChart";
import { OwnershipMap } from "./ownership";
import { orgToolNamesForCharter, runOrgTool, seatOrgTools, type OrgToolContext } from "./orgTools";
import { loadBuiltinCharters } from "./roles/charter";
import { openOrgStore, type OrgStore } from "./store/orgStore";
import type { OrgRole, Ticket } from "./types";

const charters = loadBuiltinCharters();
const built = buildOrgChart(undefined, charters, { preset: "standard" });
if (!built.ok) {
  throw new Error(JSON.stringify(built.errors));
}
const chart = built.chart;
const ownership = OwnershipMap.fromChart(chart);
const roleOf = (seat: string): OrgRole | undefined => chart.seats.find((s) => s.seat.id === seat)?.charter.role;

let tmp: string;
let store: OrgStore;
let clock = 1_000;

function ctx(seatId: string, ticketId?: string): OrgToolContext {
  const staffed = chart.seats.find((s) => s.seat.id === seatId)!;
  return {
    store,
    seat: staffed.seat,
    charter: staffed.charter,
    env: {
      roleOf,
      ownersOf: (paths) => [...ownership.ownersOf(paths).owners.values()].map((o) => o.seat!).filter(Boolean),
    },
    teams: chart.teams.map((t) => t.id),
    riskyPaths: chart.riskyPaths,
    ticketId,
    now: () => ++clock,
  };
}

const run = (seat: string, name: string, args: Record<string, unknown>, ticketId?: string) =>
  runOrgTool(name, args, ctx(seat, ticketId));

beforeEach(async () => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-tools-"));
  store = await openOrgStore({ workspaceDir: "/ws/repo", globalDir: tmp, now: () => ++clock });
});

afterEach(async () => {
  await store.close();
  fs.rmSync(tmp, { recursive: true, force: true });
});

describe("org tool catalog (ORG-022)", () => {
  it("defines every org tool with a routed, well-formed schema", () => {
    expect(orgTools.map((t) => t.function.name)).toEqual([
      BuiltInToolNames.OrgTicket,
      BuiltInToolNames.OrgMemo,
      BuiltInToolNames.OrgHandoff,
      BuiltInToolNames.OrgDecision,
      BuiltInToolNames.OrgBoard,
    ]);
    for (const tool of orgTools) {
      const params = tool.function.parameters as { type: string; properties: Record<string, any>; required?: string[] };
      expect(params.type).toBe("object");
      for (const key of params.required ?? []) {
        expect(params.properties[key], `${tool.function.name}.${key}`).toBeDefined();
      }
      for (const [key, prop] of Object.entries(params.properties)) {
        expect(prop.type, `${tool.function.name}.${key} type`).toBeDefined();
        if (prop.enum) {
          expect(prop.enum.length).toBeGreaterThan(0);
        }
        if (prop.type === "array") {
          expect(prop.items, `${tool.function.name}.${key} items`).toBeDefined();
        }
      }
      expect(tool.function.description?.length).toBeGreaterThan(20);
      expect(tool.displayTitle).toBeTruthy();
      expect(tool.wouldLikeTo).toBeTruthy();
      expect(hasToolImplementation(tool.function.name)).toBe(true);
    }
    expect(orgTools.find((t) => t.function.name === BuiltInToolNames.OrgBoard)?.readonly).toBe(true);
  });

  it("stays off the default catalogs (department only)", () => {
    const names = new Set([...allTools, ...allAvailableTools].map((t) => t.function.name));
    for (const tool of orgTools) {
      expect(names.has(tool.function.name)).toBe(false);
    }
  });

  it("refuses through callTool without a seat context", async () => {
    await expect(
      callTool(orgTools[4], {}, { tool: orgTools[4], ide: { getWorkspaceDirs: async () => [] } } as unknown as ToolExtras, { logging: false, retry: false }),
    ).rejects.toThrow(/only available inside a Knox Department seat session/);
  });

  it("routes through callTool with a seat context", async () => {
    const out = await callTool(
      orgTools[4],
      {},
      { tool: orgTools[4], ide: { getWorkspaceDirs: async () => [] }, org: ctx("tech-lead") } as unknown as ToolExtras,
      { logging: false, retry: false },
    );
    expect(out[0].content).toBe("No tickets.");
  });

  it("offers decision only to seats that may open one", () => {
    const has = (seat: string) =>
      orgToolNamesForCharter(chart.seats.find((s) => s.seat.id === seat)!.charter).includes(BuiltInToolNames.OrgDecision);
    expect(has("head-of-engineering")).toBe(true);
    expect(has("engineer-1")).toBe(false);
    expect(seatOrgTools(ctx("engineer-1")).tools.map((t) => t.function.name)).not.toContain(BuiltInToolNames.OrgDecision);
  });
});

describe("builtin_org_ticket", () => {
  it("creates a ticket with rule-based risk and the caller as reporter", async () => {
    const out = await run("product-manager", BuiltInToolNames.OrgTicket, {
      action: "create",
      title: "Add --verbose flag",
      acceptance: ["--verbose prints debug lines", "help mentions --verbose"],
      scope: ["src/cli/**", "test/cli/**"],
      risk: "L0", // ignored: risk comes from rules
      reporter: "ceo", // ignored: reporter is the caller
    });
    expect(out[0].content).toContain("KX-1");
    const t = (await store.get("ticket", "KX-1"))!;
    expect(t.reporter).toBe("product-manager");
    expect(t.state).toBe("intake");
    expect(t.risk).toBe("L1");
    expect(t.acceptance.map((a) => [a.id, a.met])).toEqual([
      ["ac-1", false],
      ["ac-2", false],
    ]);
    const events = await store.history("ticket", "KX-1");
    expect(events[0].actor).toBe("product-manager");
  });

  it("marks risky scope L3 and keeps risk from going down on edit", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, {
      action: "create",
      title: "Rotate session cookies",
      acceptance: ["x"],
      scope: ["src/auth/**"],
    });
    expect((await store.get("ticket", "KX-1"))!.risk).toBe("L3");
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "update", ticket_id: "KX-1", scope: ["src/ui/**"] });
    expect((await store.get("ticket", "KX-1"))!.risk).toBe("L3");
  });

  it("sends engineers to scope requests and keeps high priority for HoE", async () => {
    await expect(
      run("engineer-1", BuiltInToolNames.OrgTicket, { action: "create", title: "x", acceptance: ["a"], scope: ["a"] }),
    ).rejects.toThrow(/scope_request/);
    await expect(
      run("product-manager", BuiltInToolNames.OrgTicket, {
        action: "create",
        title: "x",
        acceptance: ["a"],
        scope: ["a"],
        priority: "P0",
      }),
    ).rejects.toThrow(/P0/);
    await run("head-of-engineering", BuiltInToolNames.OrgTicket, {
      action: "create",
      title: "x",
      acceptance: ["a"],
      scope: ["a"],
      priority: "P0",
    });
    expect((await store.get("ticket", "KX-1"))!.priority).toBe("P0");
  });

  it("only lets managers assign, and only to implementing seats", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "create", title: "x", acceptance: ["a"], scope: ["src/a.ts"] });
    await expect(
      run("product-manager", BuiltInToolNames.OrgTicket, { action: "update", ticket_id: "KX-1", assignee: "engineer-1" }),
    ).rejects.toThrow(/not allowed to ticket.assign/);
    await expect(
      run("engineering-manager", BuiltInToolNames.OrgTicket, { action: "update", ticket_id: "KX-1", assignee: "tech-lead" }),
    ).rejects.toThrow(/does not implement/);
    await run("engineering-manager", BuiltInToolNames.OrgTicket, {
      action: "update",
      ticket_id: "KX-1",
      assignee: "engineer-1",
      estimate: 2,
    });
    expect((await store.get("ticket", "KX-1"))!.assignee).toBe("engineer-1");
  });

  it("transitions through the workflow guards and refuses code-only states", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "create", title: "x", acceptance: ["a"], scope: ["src/a.ts"] });
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "transition", ticket_id: "KX-1", to: "triaged" });
    await expect(
      run("product-manager", BuiltInToolNames.OrgTicket, { action: "transition", ticket_id: "KX-1", to: "ready" }),
    ).rejects.toThrow(/needs an estimate/);
    await expect(
      run("release", BuiltInToolNames.OrgTicket, { action: "transition", ticket_id: "KX-1", to: "landed" }),
    ).rejects.toThrow(/set by the department runtime/);
    await expect(
      run("engineer-1", BuiltInToolNames.OrgTicket, { action: "transition", ticket_id: "KX-1", to: "approved" }),
    ).rejects.toThrow(/refused/);
  });

  it("never ticks acceptance criteria", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "create", title: "x", acceptance: ["a"], scope: ["src/a.ts"] });
    await run("product-manager", BuiltInToolNames.OrgTicket, {
      action: "update",
      ticket_id: "KX-1",
      acceptance: ["a", "b"],
      met: true,
    });
    const t = (await store.get("ticket", "KX-1")) as Ticket;
    expect(t.acceptance.map((a) => `${a.id}:${a.text}:${a.met}`)).toEqual(["ac-1:a:false", "ac-2:b:false"]);
  });

  it("files a scope-change request to the owning tech lead", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "create", title: "x", acceptance: ["a"], scope: ["src/a.ts"] });
    const out = await run(
      "engineer-1",
      BuiltInToolNames.OrgTicket,
      { action: "scope_request", paths: ["src/b.ts"], text: "need a helper" },
      "KX-1",
    );
    expect(out[0].content).toContain("tech-lead");
    const memo = (await store.list("memo")).rows[0];
    expect(memo.to).toEqual({ kind: "seat", seat: "tech-lead" });
    // ORG-065: a typed request, decided after the session; the memo links it.
    expect(memo.links).toEqual(["KX-1", "SC-1"]);
    expect(await store.get("scopeChange", "SC-1")).toMatchObject({ ticketId: "KX-1", from: "engineer-1", paths: ["src/b.ts"], state: "open" });
    const again = await run("engineer-1", BuiltInToolNames.OrgTicket, { action: "scope_request", paths: ["src/a.ts"] }, "KX-1");
    expect(again[0].content).toMatch(/already in scope/);
    await expect(
      run("engineer-1", BuiltInToolNames.OrgTicket, { action: "scope_request", paths: ["../etc/passwd"] }, "KX-1"),
    ).rejects.toThrow(/workspace-relative/);
  });
});

describe("memo, handoff, decision, board", () => {
  it("memos go to real seats or teams, never straight to the CEO", async () => {
    await run("engineer-1", BuiltInToolNames.OrgMemo, { to_seat: "tech-lead", subject: "s", body: "b" });
    await run("engineer-1", BuiltInToolNames.OrgMemo, { to_team: "core", subject: "s", body: "b" });
    await expect(run("engineer-1", BuiltInToolNames.OrgMemo, { to_seat: "ceo", subject: "s", body: "b" })).rejects.toThrow(
      /decision request/,
    );
    await expect(run("engineer-1", BuiltInToolNames.OrgMemo, { to_seat: "nobody", subject: "s", body: "b" })).rejects.toThrow(
      /unknown seat/,
    );
    expect((await store.list("memo")).rows).toHaveLength(2);
  });

  it("handoffs come only from a seat working the ticket", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, { action: "create", title: "x", acceptance: ["a"], scope: ["src/a.ts"] });
    await expect(
      run("engineer-2", BuiltInToolNames.OrgHandoff, { ticket_id: "KX-1", state_of_work: "w", next_step: "n" }),
    ).rejects.toThrow(/only a seat working/);
    await run("engineer-1", BuiltInToolNames.OrgHandoff, { state_of_work: "half done", next_step: "add test", reason: "budget" }, "KX-1");
    const h = (await store.list("handoff")).rows[0];
    expect(h).toMatchObject({ ticketId: "KX-1", from: "engineer-1", reason: "budget" });
  });

  it("decisions need decision authority and valid options", async () => {
    await expect(
      runOrgTool(
        BuiltInToolNames.OrgDecision,
        { question: "q", options: [{ id: "a", label: "A" }, { id: "b", label: "B" }] },
        ctx("engineer-1"),
      ),
    ).rejects.toThrow(/not available/);
    await run("head-of-engineering", BuiltInToolNames.OrgDecision, {
      question: "Ship behind a flag?",
      options: [
        { id: "flag", label: "Behind a flag" },
        { id: "now", label: "Ship now" },
      ],
      recommendation: "flag",
    });
    const d = (await store.list("decision")).rows[0];
    expect(d).toMatchObject({ from: "head-of-engineering", state: "open", recommendation: "flag" });
    await expect(
      run("head-of-engineering", BuiltInToolNames.OrgDecision, { question: "q", options: [{ id: "a", label: "A" }] }),
    ).rejects.toThrow();
  });

  it("board lists and searches", async () => {
    await run("product-manager", BuiltInToolNames.OrgTicket, {
      action: "create",
      title: "Verbose logging flag",
      acceptance: ["a"],
      scope: ["src/a.ts"],
    });
    const list = await run("scout-1", BuiltInToolNames.OrgBoard, { states: ["intake"] });
    expect(list[0].content).toContain("KX-1 [intake]");
    const hit = await run("scout-1", BuiltInToolNames.OrgBoard, { query: "verbose" });
    expect(hit[0].content).toContain("KX-1");
    await expect(run("scout-1", BuiltInToolNames.OrgBoard, { states: ["bogus"] })).rejects.toThrow();
  });
});
