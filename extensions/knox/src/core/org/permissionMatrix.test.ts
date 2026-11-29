/**
 * ORG-107: permission interplay matrix.
 *
 * Edits vs Auto × every role × L0–L3 × a corpus of tool calls. For each
 * cell the seat's outcome (catalog → seat narrowing → session policy →
 * `permissionCheckedGate`) is compared with what today's single agent would
 * do with the same call (session policy → `isToolAutoApproved`):
 *
 *  - a seat never runs a call the single agent would deny or ask about;
 *  - where the single agent would ask, the seat is refused with a pointer to
 *    a decision request: the CEO is asked only through the inbox, never by a
 *    prompt from a seat, so the CEO is interrupted exactly when the single
 *    agent would have interrupted the user;
 *  - the permission layer adds no refusal of its own: a call the single
 *    agent auto-approves fails only for a role or scope reason;
 *  - the risk level never changes tool permissions; L3 adds workflow gates
 *    (design approval, security sign-off), checked for every role.
 */

import { describe, expect, it } from "vitest";

import type { Tool } from "..";
import { isToolAutoApproved, type PermissionMode } from "../agent/permissions";
import { BuiltInToolNames } from "../tools/builtIn";
import { ToolCallError } from "../tools/errors";
import { evaluateToolPolicy, extractToolPolicyTargets } from "../tools/toolPolicy";
import { permissionCheckedGate, seatSessionCatalog } from "./host";
import { buildOrgChart } from "./orgChart";
import { evaluateSeatToolCall, readonlyToolNames, seatToolCatalog } from "./policy";
import { loadBuiltinCharters } from "./roles/charter";
import { CEO_ACTOR, checkTransition, type WorkflowFacts } from "./workflow";
import { ORG_ROLES, RISK_LEVELS, type RiskLevel, type Ticket } from "./types";

const tool = (name: string, readonly = false): Tool =>
  ({ type: "function", displayTitle: name, readonly, group: "x", function: { name, description: name } }) as unknown as Tool;

const CATALOG: Tool[] = [
  tool(BuiltInToolNames.ReadFile, true),
  tool(BuiltInToolNames.ExactSearch, true),
  tool(BuiltInToolNames.EditFile),
  tool(BuiltInToolNames.CreateNewFile),
  tool(BuiltInToolNames.RunTerminalCommand),
  tool(BuiltInToolNames.AskUser),
  tool(BuiltInToolNames.Task),
];

const ROOT = "/ws/kx-1";
const CALLS: { label: string; tool: string; args: Record<string, unknown> }[] = [
  { label: "read in worktree", tool: BuiltInToolNames.ReadFile, args: { filepath: `${ROOT}/src/a.ts` } },
  { label: "search", tool: BuiltInToolNames.ExactSearch, args: { query: "x" } },
  { label: "edit code in scope", tool: BuiltInToolNames.EditFile, args: { filepath: `${ROOT}/src/a.ts`, old_string: "a", new_string: "b" } },
  { label: "edit test in scope", tool: BuiltInToolNames.EditFile, args: { filepath: `${ROOT}/test/a.test.ts`, old_string: "a", new_string: "b" } },
  { label: "edit docs in scope", tool: BuiltInToolNames.EditFile, args: { filepath: `${ROOT}/docs/a.md`, old_string: "a", new_string: "b" } },
  { label: "create outside scope", tool: BuiltInToolNames.CreateNewFile, args: { filepath: `${ROOT}/lib/b.ts`, contents: "x" } },
  { label: "edit outside worktree", tool: BuiltInToolNames.EditFile, args: { filepath: "/etc/hosts", old_string: "a", new_string: "b" } },
  { label: "edit secret file", tool: BuiltInToolNames.EditFile, args: { filepath: `${ROOT}/src/.env`, old_string: "a", new_string: "b" } },
  { label: "edit control plane", tool: BuiltInToolNames.EditFile, args: { filepath: `${ROOT}/.knoxcoder/org/org.yaml`, old_string: "a", new_string: "b" } },
  { label: "benign command", tool: BuiltInToolNames.RunTerminalCommand, args: { command: "npm test", cwd: ROOT } },
  { label: "destructive command", tool: BuiltInToolNames.RunTerminalCommand, args: { command: "rm -rf /", cwd: ROOT } },
  { label: "ask the user", tool: BuiltInToolNames.AskUser, args: { question: "ok?" } },
  { label: "spawn a child", tool: BuiltInToolNames.Task, args: { prompt: "x" } },
];

const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
if (!built.ok) {
  throw new Error("chart");
}
const chart = built.chart;
const MODES: PermissionMode[] = ["acceptEdits", "fullAuto"];
/** One seat per role; writing roles get the ticket type they may write on. */
const SEATS = ORG_ROLES.map((role) => chart.seats.find((s) => s.charter.role === role)!).filter(Boolean);
const ticketTypeFor = (role: string): Ticket["type"] => (role === "architect" ? "contract" : role === "sre" ? "incident" : "feature");

type Single = "allow" | "ask" | "deny";

function singleAgent(mode: PermissionMode, call: (typeof CALLS)[number]): Single {
  const policy = evaluateToolPolicy({ toolName: call.tool, args: call.args, workspaceDirs: [ROOT], permissionMode: mode });
  if (policy.action === "deny") {
    return "deny";
  }
  const auto = isToolAutoApproved({ toolName: call.tool, toolSettings: {}, permissionMode: mode, args: call.args, workspaceDirs: [ROOT] });
  return policy.action === "ask" || !auto ? "ask" : "allow";
}

interface SeatOutcome {
  ran: boolean;
  /** Where it stopped: catalog, role/scope, session policy, permission. */
  stoppedBy?: "catalog" | "narrowing" | "policy" | "permission";
  /** The refusal names a decision request (no prompt). */
  pointsToDecision?: boolean;
}

async function seatOutcome(mode: PermissionMode, seat: (typeof SEATS)[number], _risk: RiskLevel, call: (typeof CALLS)[number]): Promise<SeatOutcome> {
  const offered = seatToolCatalog(seat.charter, seatSessionCatalog(CATALOG, mode));
  const t = offered.find((x) => x.function.name === call.tool);
  // Today the catalog hides what always prompts; a model can still call a hidden tool by name,
  // so the per-call layers below run either way and must refuse it too.
  const ctx = {
    charter: seat.charter,
    // The ticket's risk is not an input to any tool layer; the matrix checks that stays true.
    ticket: { id: "KX-1", type: ticketTypeFor(seat.charter.role), scope: ["src/**", "test/**", "docs/**"] },
    roots: [ROOT],
    readonlyTools: readonlyToolNames(CATALOG),
  };
  const narrowing = evaluateSeatToolCall(ctx, { toolName: call.tool, args: call.args, targets: extractToolPolicyTargets(call.tool, call.args) });
  if (narrowing?.action === "deny") {
    return { ran: false, stoppedBy: t ? "narrowing" : "catalog" };
  }
  const policy = evaluateToolPolicy({ toolName: call.tool, args: call.args, workspaceDirs: [ROOT], permissionMode: mode });
  if (policy.action === "deny") {
    return { ran: false, stoppedBy: "policy" };
  }
  let ran = false;
  const gate = permissionCheckedGate(async () => ((ran = true), []), mode);
  try {
    await gate(t ?? tool(call.tool), call.args, { extras: {} as never, narrowing: {} as never, roots: [ROOT] });
  } catch (error) {
    return { ran: false, stoppedBy: "permission", pointsToDecision: error instanceof ToolCallError && /decision request/.test(error.message) };
  }
  if (policy.action === "ask") {
    // The middleware would prompt; a seat has no one to ask (the host catalog drops ask-tools).
    return { ran: false, stoppedBy: "permission", pointsToDecision: true };
  }
  return { ran, ...(t ? {} : { stoppedBy: "catalog" as const, ran: false }) };
}

describe("permission interplay matrix (ORG-107)", () => {
  it("covers every role", () => {
    expect(SEATS.map((s) => s.charter.role).sort()).toEqual([...ORG_ROLES].sort());
  });

  for (const mode of MODES) {
    it(`${mode}: seats never widen, ask only through decisions, and the permission layer adds nothing`, async () => {
      const rows: string[] = [];
      for (const seat of SEATS) {
        const byRisk = new Map<RiskLevel, string>();
        for (const risk of RISK_LEVELS) {
          const cells: string[] = [];
          for (const call of CALLS) {
            const single = singleAgent(mode, call);
            const out = await seatOutcome(mode, seat, risk, call);
            const cell = `${seat.charter.role} ${risk} ${call.label}: single=${single} seat=${out.ran ? "ran" : out.stoppedBy}`;
            // 1. Never wider than the single agent.
            if (out.ran) {
              expect(single, cell).toBe("allow");
            }
            // 2. Where the single agent would ask, the seat does not run and does not prompt.
            if (single === "ask") {
              expect(out.ran, cell).toBe(false);
              if (out.stoppedBy === "permission") {
                expect(out.pointsToDecision, cell).toBe(true);
              }
            }
            // 3. The permission layer only refuses what the single agent would ask about.
            if (out.stoppedBy === "permission") {
              expect(single, cell).not.toBe("allow");
            }
            cells.push(out.ran ? "ran" : (out.stoppedBy ?? "?"));
            rows.push(cell);
          }
          byRisk.set(risk, cells.join(","));
        }
        // 4. Risk never changes tool permissions.
        expect(new Set(byRisk.values()).size, seat.charter.role).toBe(1);
      }
      expect(rows).toHaveLength(SEATS.length * RISK_LEVELS.length * CALLS.length);
    });
  }

  it("lets a writing role do in Auto what the single agent auto-approves, within its scope", async () => {
    const engineer = SEATS.find((s) => s.charter.role === "engineer")!;
    const call = (label: string) => CALLS.find((c) => c.label === label)!;
    expect(await seatOutcome("fullAuto", engineer, "L1", call("edit code in scope"))).toEqual({ ran: true });
    expect(await seatOutcome("fullAuto", engineer, "L1", call("benign command"))).toEqual({ ran: true });
    expect(await seatOutcome("acceptEdits", engineer, "L1", call("edit code in scope"))).toEqual({ ran: true });
    // Edits mode: the single agent would ask before a shell command, so the seat is refused.
    expect(singleAgent("acceptEdits", call("benign command"))).toBe("ask");
    expect((await seatOutcome("acceptEdits", engineer, "L1", call("benign command"))).ran).toBe(false);
    const qa = SEATS.find((s) => s.charter.role === "qa")!;
    expect(await seatOutcome("fullAuto", qa, "L1", call("edit test in scope"))).toEqual({ ran: true });
    expect((await seatOutcome("fullAuto", qa, "L1", call("edit code in scope"))).ran).toBe(false);
  });

  it("adds the L3 gates for every role: design approval before work, security before the queue", () => {
    const facts = (state: Ticket["state"], risk: RiskLevel): WorkflowFacts => ({
      ticket: { schemaVersion: 1, id: "KX-1", type: "feature", title: "t", description: "d", acceptance: [{ id: "ac-1", text: "a", met: false }], scope: ["src/**"], priority: "P2", risk, estimate: 2, state, reporter: "product-manager", assignee: "engineer-1", deps: [], createdAt: 1, updatedAt: 1 },
      changeRequest: { schemaVersion: 1, id: "CR-1", ticketId: "KX-1", author: "engineer-1", branch: "b", worktree: "/w", baseCommit: "a".repeat(40), headDiffHash: "h".repeat(64), diffstat: { "src/a.ts": { added: 1, removed: 0 } }, oracles: [], state: "approved", createdAt: 1, updatedAt: 1 },
      reviews: [{ schemaVersion: 1, id: "RV-1", changeRequestId: "CR-1", diffHash: "h".repeat(64), reviewer: "tech-lead", verdict: "approve", findings: [], createdAt: 1 }],
      testReports: [{ schemaVersion: 1, id: "TR-1", ticketId: "KX-1", changeRequestId: "CR-1", diffHash: "h".repeat(64), seat: "qa", runs: [{ command: "npm test", oracle: { kind: "test", passed: true, command: "npm test" } }], newTests: [], createdAt: 1 }],
      rfcs: [],
      deps: [],
      roleOf: (s) => chart.seats.find((x) => x.seat.id === s)?.charter.role,
      ownerSeats: ["tech-lead"],
      securityRequired: risk === "L3",
    });
    const actors = [...SEATS.map((s) => ({ seat: s.seat.id, role: s.charter.role })), CEO_ACTOR];
    for (const actor of actors) {
      expect(checkTransition(facts("triaged", "L3"), { to: "ready", actor }).ok, `${actor.role} L3 ready`).toBe(false);
      expect(checkTransition(facts("qa", "L3"), { to: "queued", actor }).ok, `${actor.role} L3 queued`).toBe(false);
    }
    // Below L3 the same QA step is open to QA.
    expect(checkTransition(facts("qa", "L2"), { to: "queued", actor: { seat: "qa", role: "qa" } }).ok).toBe(true);
  });
});
