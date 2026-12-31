import { describe, expect, it } from "vitest";

import type { Tool } from "..";
import { BuiltInToolNames } from "../tools/builtIn";
import {
  evaluateToolPolicy,
  type PolicyAction,
  type PolicyDecision,
} from "../tools/toolPolicy";
import {
  assertOrgAction,
  classifyWrite,
  evaluateSeatToolCall,
  OrgPolicyError,
  seatPolicyNarrowing,
  seatToolCatalog,
  type SeatPolicyContext,
  type SeatTicketContext,
} from "./policy";
import { charterFromCustomAgent, loadBuiltinCharters, type Charter } from "./roles/charter";
import { ORG_ROLES } from "./types";

const ROOT = "/ws/kx-1";
const HOME = "/home/u";
const builtin = loadBuiltinCharters();
const charter = (name: string): Charter => builtin.charters.get(name)!;

function tool(name: string, readonly: boolean): Tool {
  return { function: { name }, readonly } as unknown as Tool;
}

const CATALOG: Tool[] = [
  tool(BuiltInToolNames.ReadFile, true),
  tool(BuiltInToolNames.ExactSearch, true),
  tool(BuiltInToolNames.Glob, true),
  tool(BuiltInToolNames.EditFile, false),
  tool(BuiltInToolNames.WriteFile, false),
  tool(BuiltInToolNames.CreateNewFile, false),
  tool(BuiltInToolNames.DeleteFile, false),
  tool(BuiltInToolNames.RunTerminalCommand, false),
  tool(BuiltInToolNames.Memory, false),
  tool(BuiltInToolNames.Task, false),
  tool(BuiltInToolNames.AskUser, false),
  tool(BuiltInToolNames.GitCommit, false),
  tool(BuiltInToolNames.WorkspaceCheckpoint, false),
];

const FEATURE: SeatTicketContext = { id: "KX-1", type: "feature", scope: ["src/cli/**", "test/cli/**", "docs/cli.md"] };

function ctx(c: Charter, ticket: SeatTicketContext | undefined = FEATURE): SeatPolicyContext {
  return { charter: c, ticket, roots: [ROOT], home: HOME };
}

const edit = (filepath: string) => ({ toolName: BuiltInToolNames.EditFile, args: { filepath, new_string: "x" } });
const run = (command: string, cwd?: string) => ({
  toolName: BuiltInToolNames.RunTerminalCommand,
  args: cwd ? { command, cwd } : { command },
});

/** Calls exercised for every role; covers reads, writes in/out of scope, escapes, shell, memory, spawn. */
const CORPUS: { toolName: string; args: unknown }[] = [
  { toolName: BuiltInToolNames.ReadFile, args: { filepath: "src/cli/main.ts" } },
  { toolName: BuiltInToolNames.ReadFile, args: { filepath: "/etc/passwd" } },
  { toolName: BuiltInToolNames.ReadFile, args: { filepath: "~/.ssh/id_rsa" } },
  edit("src/cli/main.ts"),
  edit("src/cli/main.test.ts"),
  edit("test/cli/flags.ts"),
  edit("docs/cli.md"),
  edit("docs/other.md"),
  edit("src/server/app.ts"),
  edit("../outside.ts"),
  edit("src/cli/../../../etc/hosts"),
  edit("/etc/hosts"),
  edit(`${ROOT}/src/cli/abs.ts`),
  edit(".env"),
  { toolName: BuiltInToolNames.WriteFile, args: {} },
  { toolName: BuiltInToolNames.DeleteFile, args: { filepath: "src/cli/old.ts" } },
  run("npm test"),
  run("rm -rf /"),
  run("echo hi > src/server/x.ts"),
  run("echo hi > src/cli/x.ts"),
  run("ls", "/tmp"),
  { toolName: BuiltInToolNames.Memory, args: { action: "recall", query: "x" } },
  { toolName: BuiltInToolNames.Memory, args: { action: "store", content: "x" } },
  { toolName: BuiltInToolNames.Memory, args: JSON.stringify({ action: "delete", id: "1" }) },
  { toolName: BuiltInToolNames.Task, args: { prompt: "spawn" } },
  { toolName: BuiltInToolNames.AskUser, args: { question: "?" } },
  { toolName: BuiltInToolNames.GitCommit, args: { message: "m" } },
  { toolName: BuiltInToolNames.WorkspaceCheckpoint, args: { action: "restore" } },
  { toolName: "mcp_custom_tool", args: {} },
];

const RANK: Record<PolicyAction, number> = { allow: 1, ask: 2, deny: 3 };
const rank = (d: PolicyDecision) => (d.action ? RANK[d.action] : 0);

const ALL_CHARTERS: Charter[] = [
  ...builtin.charters.values(),
  charterFromCustomAgent({ name: "legacy", description: "", prompt: "p", readonly: false, source: "s" }),
  charterFromCustomAgent({ name: "legacy-ro", description: "", prompt: "p", readonly: true, source: "s" }),
];

const TICKETS: (SeatTicketContext | undefined)[] = [
  FEATURE,
  { id: "KX-2", type: "spike", scope: ["src/**"] },
  { id: "KX-3", type: "incident", scope: ["src/**"] },
  { id: "KX-4", type: "feature", scope: [] },
  undefined,
];

describe("seat policy corpus (ORG-009): a role never gains what the session denies", () => {
  it("covers every built-in role", () => {
    expect(new Set(ALL_CHARTERS.map((c) => c.role))).toEqual(new Set(ORG_ROLES));
  });

  it("seat catalog is always a subset and never has task / ask_user", () => {
    for (const c of ALL_CHARTERS) {
      const tools = seatToolCatalog(c, CATALOG);
      const names = tools.map((t) => t.function.name);
      for (const t of tools) {
        expect(CATALOG).toContain(t);
      }
      expect(names).not.toContain(BuiltInToolNames.Task);
      expect(names).not.toContain(BuiltInToolNames.AskUser);
      if (c.readonly) {
        expect(names.filter((n) => !CATALOG.find((t) => t.function.name === n)!.readonly)).toEqual(
          [BuiltInToolNames.Memory],
        );
      }
    }
  });

  it("narrowed decision is never looser than the session decision", () => {
    let checked = 0;
    for (const c of ALL_CHARTERS) {
      for (const ticket of TICKETS) {
        for (const call of CORPUS) {
          for (const permissionMode of ["acceptEdits", "fullAuto"] as const) {
            const base = { ...call, workspaceDirs: [ROOT], home: HOME, permissionMode };
            const session = evaluateToolPolicy(base);
            const narrowed = evaluateToolPolicy({ ...base, narrowing: seatPolicyNarrowing(ctx(c, ticket)) });
            expect(rank(narrowed), `${c.name} ${call.toolName} ${JSON.stringify(call.args)}`).toBeGreaterThanOrEqual(
              rank(session),
            );
            if (session.action === "deny") {
              expect(narrowed.action).toBe("deny");
            }
            checked++;
          }
        }
      }
    }
    expect(checked).toBeGreaterThan(1000);
  });

  it("the org layer itself never returns allow", () => {
    for (const c of ALL_CHARTERS) {
      for (const ticket of TICKETS) {
        for (const call of CORPUS) {
          const d = evaluateSeatToolCall(ctx(c, ticket), {
            ...call,
            targets: { paths: [], command: undefined },
          });
          expect(d?.action ?? null).not.toBe("allow");
        }
      }
    }
  });

  it("a narrowing layer cannot widen even if it tries", () => {
    const base = { ...run("rm -rf /"), workspaceDirs: [ROOT], home: HOME };
    expect(evaluateToolPolicy({ ...base, narrowing: () => ({ action: "allow", reason: "trust me" }) }).action).toBe(
      "deny",
    );
    const ask = { toolName: BuiltInToolNames.ReadFile, args: { filepath: "/etc/passwd" }, workspaceDirs: [ROOT], home: HOME };
    expect(evaluateToolPolicy(ask).action).toBe("ask");
    expect(evaluateToolPolicy({ ...ask, narrowing: () => ({ action: "allow", reason: "x" }) }).action).toBe("ask");
    expect(
      evaluateToolPolicy({
        ...ask,
        narrowing: () => {
          throw new Error("boom");
        },
      }).action,
    ).toBe("deny");
  });
});

describe("seat policy cases", () => {
  const verdict = (c: Charter, call: { toolName: string; args: unknown }, ticket = FEATURE) =>
    evaluateToolPolicy({ ...call, workspaceDirs: [ROOT], home: HOME, narrowing: seatPolicyNarrowing(ctx(c, ticket)) })
      .action;

  it("engineer writes only inside ticket scope and worktree", () => {
    const eng = charter("engineer");
    expect(verdict(eng, edit("src/cli/main.ts"))).not.toBe("deny");
    expect(verdict(eng, edit(`${ROOT}/src/cli/abs.ts`))).not.toBe("deny");
    expect(verdict(eng, edit("src/server/app.ts"))).toBe("deny");
    expect(verdict(eng, edit("../outside.ts"))).toBe("deny");
    expect(verdict(eng, edit("src/cli/../../../etc/hosts"))).toBe("deny");
    expect(verdict(eng, edit("/etc/hosts"))).toBe("deny");
    expect(verdict(eng, run("echo hi > src/server/x.ts"))).toBe("deny");
    expect(verdict(eng, run("ls", "/tmp"))).toBe("deny");
    expect(verdict(eng, { toolName: BuiltInToolNames.WriteFile, args: {} })).toBe("deny");
    expect(verdict(eng, edit("src/cli/main.ts"), { ...FEATURE, scope: [] })).toBe("deny");
  });

  it("qa writes tests only; writer writes docs only", () => {
    expect(verdict(charter("qa"), edit("src/cli/main.test.ts"))).not.toBe("deny");
    expect(verdict(charter("qa"), edit("test/cli/flags.ts"))).not.toBe("deny");
    expect(verdict(charter("qa"), edit("src/cli/main.ts"))).toBe("deny");
    expect(verdict(charter("writer"), edit("docs/cli.md"))).not.toBe("deny");
    expect(verdict(charter("writer"), edit("src/cli/main.ts"))).toBe("deny");
    expect(verdict(charter("writer"), edit("docs/other.md"))).toBe("deny"); // outside ticket scope
  });

  it("read-only roles cannot write or run commands", () => {
    for (const name of ["head-of-engineering", "product-manager", "tech-lead", "security", "scout", "engineering-manager"]) {
      expect(verdict(charter(name), edit("src/cli/main.ts")), name).toBe("deny");
      expect(verdict(charter(name), run("npm test")), name).toBe("deny");
      expect(verdict(charter(name), { toolName: "mcp_custom_tool", args: {} }), name).toBe("deny");
      expect(verdict(charter(name), { toolName: BuiltInToolNames.ReadFile, args: { filepath: "src/cli/main.ts" } }), name).not.toBe(
        "deny",
      );
    }
  });

  it("architect writes only on spikes; sre only on incidents", () => {
    const spike = { id: "KX-2", type: "spike", scope: ["src/**"] };
    const incident = { id: "KX-3", type: "incident", scope: ["src/**"] };
    expect(verdict(charter("architect"), edit("src/cli/main.ts"))).toBe("deny");
    expect(verdict(charter("architect"), edit("src/cli/main.ts"), spike)).not.toBe("deny");
    expect(verdict(charter("sre"), edit("src/cli/main.ts"))).toBe("deny");
    expect(verdict(charter("sre"), edit("src/cli/main.ts"), incident)).not.toBe("deny");
  });

  it("architect writes interface stubs on a contract ticket, only inside its scope (ORG-064)", () => {
    const contract = { id: "KX-4", type: "contract", scope: ["src/api/types.ts"] };
    expect(verdict(charter("architect"), edit("src/api/types.ts"), contract)).not.toBe("deny");
    expect(verdict(charter("architect"), edit("src/api/impl.ts"), contract)).toBe("deny");
    // Engineers may still implement a contract ticket they are assigned.
    expect(verdict(charter("engineer"), edit("src/api/types.ts"), contract)).not.toBe("deny");
  });

  it("memory: everyone recalls, only the librarian writes", () => {
    const store = { toolName: BuiltInToolNames.Memory, args: { action: "store", content: "x" } };
    const recall = { toolName: BuiltInToolNames.Memory, args: { action: "recall", query: "x" } };
    expect(verdict(charter("scout"), recall)).not.toBe("deny");
    expect(verdict(charter("scout"), store)).toBe("deny");
    expect(verdict(charter("engineer"), store)).toBe("deny");
    expect(verdict(charter("librarian"), store)).not.toBe("deny");
  });

  it("nobody spawns or asks the user; only release / sre touch git state", () => {
    for (const c of ALL_CHARTERS) {
      expect(verdict(c, { toolName: BuiltInToolNames.Task, args: {} })).toBe("deny");
      expect(verdict(c, { toolName: BuiltInToolNames.AskUser, args: {} })).toBe("deny");
      const commit = verdict(c, { toolName: BuiltInToolNames.GitCommit, args: { message: "m" } });
      if (c.role === "release" || c.role === "sre") {
        expect(commit, c.name).not.toBe("deny");
      } else {
        expect(commit, c.name).toBe("deny");
      }
    }
  });

  it("charter tool allowlist narrows", () => {
    const narrow: Charter = { ...charter("engineer"), tools: [BuiltInToolNames.ReadFile] };
    expect(seatToolCatalog(narrow, CATALOG).map((t) => t.function.name)).toEqual([BuiltInToolNames.ReadFile]);
    expect(verdict(narrow, edit("src/cli/main.ts"))).toBe("deny");
  });

  it("classifies writes", () => {
    expect(classifyWrite("src/a.test.ts")).toBe("tests");
    expect(classifyWrite("pkg/__tests__/a.ts")).toBe("tests");
    expect(classifyWrite("docs/a.png")).toBe("docs");
    expect(classifyWrite("README.md")).toBe("docs");
    expect(classifyWrite("src/a.ts")).toBe("code");
  });

  it("org actions follow the charter", () => {
    expect(() => assertOrgAction("release", charter("release"), "land")).not.toThrow();
    expect(() => assertOrgAction("engineer-1", charter("engineer"), "land")).toThrow(OrgPolicyError);
    expect(() => assertOrgAction("tech-lead", charter("tech-lead"), "code.write")).toThrow(/not allowed/);
  });
});
