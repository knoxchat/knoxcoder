/**
 * ORG-032: scripted Department golden task — "add a CLI flag with a test".
 *
 * CEO → HoE (intake) → PM (plan) → EM (staffing) → Engineer → TL (request
 * changes once) → Engineer → TL (approve) → QA → Release → PM (acceptance)
 * → HoE (status report), with a scripted model per seat over the real loop,
 * `callTool` middleware, seat policy, sqlite store, guards, and stages.
 *
 * Asserts the event log, separation of duties, and the final bytes of the
 * user's tree.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { Tool, ToolExtras } from "../..";
import { createNewFileTool, editFileTool, readFileTool } from "../../tools/index";
import { withIdePorts } from "../../tools/toolPorts";
import { createScriptedLlm, type ScriptedTurn } from "../harness";
import {
  callToolGate,
  createSeatRunner,
  workflowEnvFor,
  type Department,
} from "../../org/department";
import { buildOrgChart } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import { loadBuiltinCharters } from "../../org/roles/charter";
import { loadBenchInput, measureEpic } from "../../org/benchMetrics";
import { runEpic } from "../../org/runEpic";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import type { TicketState } from "../../org/types";
import {
  createMemoryIde,
  createMemoryLander,
  createMemoryWorktrees,
  createPredicateVerifier,
  USER_ROOT,
  type Files,
} from "./fixtures";

const CLI_BEFORE = `export function parseArgs(argv: string[]): { help: boolean } {
  return { help: argv.includes("--help") };
}
export const HELP = "usage: tool [--help]";
`;
const TEST_BEFORE = `import { parseArgs } from "../src/cli";
test("--help", () => expect(parseArgs(["--help"]).help).toBe(true));
`;
const CLI_AFTER = `export function parseArgs(argv: string[]): { help: boolean; verbose: boolean } {
  return { help: argv.includes("--help"), verbose: argv.includes("--verbose") };
}
export const HELP = "usage: tool [--help] [--verbose]";
`;
const TEST_AFTER = `${TEST_BEFORE}test("--verbose", () => expect(parseArgs(["--verbose"]).verbose).toBe(true));
`;

const json = (value: unknown): ScriptedTurn => ({ content: `\`\`\`json\n${JSON.stringify(value)}\n\`\`\`` });
const call = (name: string, args: Record<string, unknown>): ScriptedTurn => ({ toolCalls: [{ name, args }] });

function scripts(overrides: Partial<Record<string, ScriptedTurn[]>> = {}): Record<string, ScriptedTurn[]> {
  return {
    "head-of-engineering": [
      json({ title: "Add --verbose CLI flag", successMetric: "--verbose is parsed, documented, and tested" }),
      json({ summary: "Shipped --verbose with a test.", risks: [], asks: [] }),
    ],
    "product-manager": [
      json({
        tickets: [
          {
            title: "Add --verbose flag",
            type: "feature",
            description: "parseArgs gains a verbose boolean.",
            acceptance: ["parseArgs returns verbose: true for --verbose", "HELP mentions --verbose", "a test covers --verbose"],
            scope: ["src/cli.ts", "test/cli.test.ts"],
          },
        ],
      }),
      json({
        criteria: [
          { id: "ac-1", met: true, evidence: "ev-3" },
          { id: "ac-2", met: true, evidence: "ev-2" },
          { id: "ac-3", met: true, evidence: "ev-4" },
        ],
      }),
    ],
    "engineering-manager": [json({ tickets: [{ index: 0, estimate: 2, assignee: "engineer-1" }] })],
    "engineer-1": [
      // Session 1: flag + test, but HELP is forgotten.
      call(readFileTool.function.name, { filepath: "src/cli.ts" }),
      call(editFileTool.function.name, {
        filepath: "src/cli.ts",
        edits: [
          { old_string: "{ help: boolean }", new_string: "{ help: boolean; verbose: boolean }" },
          { old_string: 'help: argv.includes("--help") }', new_string: 'help: argv.includes("--help"), verbose: argv.includes("--verbose") }' },
        ],
      }),
      // Out of scope: the seat policy must deny this before the gate.
      call(createNewFileTool.function.name, { filepath: "src/server.ts", contents: "export {};\n" }),
      call(editFileTool.function.name, {
        filepath: "test/cli.test.ts",
        old_string: 'toBe(true));\n',
        new_string: 'toBe(true));\ntest("--verbose", () => expect(parseArgs(["--verbose"]).verbose).toBe(true));\n',
      }),
      json({ summary: "Added --verbose and a test." }),
      // Session 2: address the review.
      call(editFileTool.function.name, {
        filepath: "src/cli.ts",
        old_string: '"usage: tool [--help]"',
        new_string: '"usage: tool [--help] [--verbose]"',
      }),
      json({ summary: "HELP now lists --verbose." }),
    ],
    "tech-lead": [
      call(readFileTool.function.name, { filepath: "src/cli.ts" }),
      // A reviewer that tries to "just fix it" is read-only.
      call(editFileTool.function.name, { filepath: "src/cli.ts", old_string: "tool", new_string: "TOOL" }),
      json({
        verdict: "request_changes",
        summary: "HELP is stale.",
        findings: [{ file: "src/cli.ts", line: 4, severity: "major", message: "HELP does not mention --verbose" }],
      }),
      json({ verdict: "approve", summary: "Looks good.", findings: [] }),
    ],
    qa: [call(readFileTool.function.name, { filepath: "test/cli.test.ts" }), json({ verdict: "pass", summary: "--verbose covered." })],
    ...overrides,
  } as Record<string, ScriptedTurn[]>;
}

interface Harness {
  dep: Department;
  store: OrgStore;
  user: Files;
  worktrees: ReturnType<typeof createMemoryWorktrees>;
  lander: ReturnType<typeof createMemoryLander>;
  verifies: { purpose: "worktree" | "tests" | "integrated"; root: string; passed: boolean }[];
  writes: string[];
  /** Failed tool calls per seat: `seat: tool: error`. */
  toolErrors: string[];
}

let tmp: string;
let open: OrgStore[] = [];

beforeEach(() => {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "knox-org-eval-"));
});

afterEach(async () => {
  for (const s of open) {
    await s.close();
  }
  open = [];
  fs.rmSync(tmp, { recursive: true, force: true });
});

async function harness(
  seatScripts: Record<string, ScriptedTurn[]>,
  opts: { integratedPasses?: (files: Files) => boolean } = {},
): Promise<Harness> {
  let clock = 1_700_000_000_000;
  const now = () => ++clock;
  const store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
  open.push(store);
  const built = buildOrgChart(undefined, loadBuiltinCharters(), { preset: "standard" });
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);
  const env = workflowEnvFor(chart, ownership);
  const user: Files = new Map([
    ["package.json", '{"scripts":{"test":"vitest"}}\n'],
    ["src/cli.ts", CLI_BEFORE],
    ["test/cli.test.ts", TEST_BEFORE],
  ]);
  const writes: string[] = [];
  const userIde = createMemoryIde(USER_ROOT, user, writes);
  const llms = new Map(Object.entries(seatScripts).map(([seat, turns]) => [seat, createScriptedLlm(turns)]));
  const catalog: Tool[] = [readFileTool, editFileTool, createNewFileTool];
  const toolErrors: string[] = [];
  const runSeat = createSeatRunner({
    onSeatStep: (seat, step) => {
      for (const r of step.results) {
        if (!r.ok) {
          toolErrors.push(`${seat}: ${r.name}: ${r.error ?? ""}`);
        }
      }
    },
    chart,
    store,
    env,
    catalog,
    now,
    extrasFor: (s) =>
      ({
        ...withIdePorts(userIde),
        llm: llms.get(s.seat.id) ?? createScriptedLlm([{ content: "(no script for this seat)" }]),
        fetch: async () => new Response(),
        tool: readFileTool,
      }) as unknown as ToolExtras,
    gate: callToolGate({ logging: false, retry: false, timeout: false, circuitBreaker: false }),
  });
  const verifies: Harness["verifies"] = [];
  const verifier = createPredicateVerifier(
    "npm test",
    async (read, target) => {
      const cli = (await read("src/cli.ts")) ?? "";
      const test = (await read("test/cli.test.ts")) ?? "";
      const ok = cli.includes('verbose: argv.includes("--verbose")') && test.includes('"--verbose"');
      return target.purpose === "integrated" && opts.integratedPasses ? ok && opts.integratedPasses(user) : ok;
    },
    verifies,
  );
  const worktrees = createMemoryWorktrees(user, writes);
  const lander = createMemoryLander(user, userIde);
  const dep: Department = {
    store,
    chart,
    ownership,
    env,
    runSeat,
    worktrees,
    verifier,
    lander,
    now,
    log: () => {},
  };
  return { dep, store, user, worktrees, lander, verifies, writes, toolErrors };
}

/** (state, actor) for every ticket event that changed state. */
async function stateTrail(store: OrgStore, id: string): Promise<[TicketState, string][]> {
  const trail: [TicketState, string][] = [];
  let last: string | undefined;
  for (const e of await store.history("ticket", id)) {
    const state = (e.row as { state?: TicketState } | null)?.state;
    if (state && state !== last) {
      trail.push([state, e.actor]);
      last = state;
    }
  }
  return trail;
}

describe("ORG-032 golden: add a CLI flag with a test", () => {
  it("runs CEO sentence → landed, reviewed, tested, accepted change", async () => {
    const h = await harness(scripts());
    const result = await runEpic(h.dep, { message: "Add a --verbose CLI flag with a test." });
    expect(result.kind).toBe("epic");
    if (result.kind !== "epic") {
      return;
    }
    expect(result.intake.classification.level).toBe("L1");
    expect(result.planning.ok).toBe(true);
    expect(result.tickets).toEqual([
      { id: "KX-1", state: "done", stages: ["engineer", "review", "engineer", "review", "qa", "land", "accept", "docs"] },
    ]);
    // ORG-121: the bench metrics over the record: one landed-green ticket, no SoD violation, no CEO interrupt.
    const metrics = measureEpic(await loadBenchInput(h.store, h.dep.env.roleOf), result.intake.epic.id);
    expect(metrics).toMatchObject({ tickets: 1, landed: 1, landedGreen: 1, reopened: 0, sodViolations: [], ceoInterrupts: 0 });
    expect(metrics.tokens).toBeGreaterThan(0);
    // ORG-114: the exported parseArgs changed, so the Writer has a docs ticket in the backlog.
    const docs = (await h.store.list("ticket")).rows.filter((t) => t.type === "docs");
    expect(docs).toHaveLength(1);
    expect(docs[0]).toMatchObject({ state: "ready", assignee: "writer", priority: "P3" });
    expect(docs[0].epicId).toBeUndefined();
    expect(docs[0].acceptance.map((a) => a.text)).toEqual(["The docs match the current `HELP`", "The docs match the current `parseArgs`"]);

    // Final bytes on the user's tree; nothing else changed.
    expect(h.user.get("src/cli.ts")).toBe(CLI_AFTER);
    expect(h.user.get("test/cli.test.ts")).toBe(TEST_AFTER);
    expect([...h.user.keys()].sort()).toEqual(["package.json", "src/cli.ts", "test/cli.test.ts"]);
    // Seats only ever wrote inside the ticket worktree; only the land wrote the user tree.
    const userWrites = h.writes.filter((w) => w.startsWith(`${USER_ROOT}/`));
    expect(userWrites).toEqual([]);
    expect(h.writes.some((w) => w.includes("src/server.ts"))).toBe(false);
    // Exactly two calls failed, both on seat policy: scope for the engineer, and
    // the read-only reviewer is never even offered a write tool.
    expect(h.toolErrors).toHaveLength(2);
    expect(h.toolErrors[0]).toMatch(/^engineer-1: builtin_create_new_file: .*outside ticket KX-1 scope/);
    expect(h.toolErrors[1]).toBe('tech-lead: builtin_edit_file: Tool "builtin_edit_file" is not available to seat tech-lead.');
    expect(h.worktrees.trees.size).toBe(0);

    // Event log: every state change and who made it.
    expect(await stateTrail(h.store, "KX-1")).toEqual([
      ["intake", "product-manager"],
      ["triaged", "product-manager"],
      ["ready", "engineering-manager"],
      ["in_progress", "engineer-1"],
      ["in_review", "engineer-1"],
      ["changes_requested", "tech-lead"],
      ["in_progress", "engineer-1"],
      ["in_review", "engineer-1"],
      ["approved", "tech-lead"],
      ["qa", "qa"],
      ["queued", "qa"],
      ["landing", "release"],
      ["landed", "release"],
      ["accepted", "product-manager"],
      ["done", "product-manager"],
    ]);

    // Separation of duties.
    const [cr] = (await h.store.list("changeRequest")).rows;
    expect(cr).toMatchObject({ ticketId: "KX-1", author: "engineer-1", state: "landed" });
    const reviews = (await h.store.list("review")).rows.sort((a, b) => a.createdAt - b.createdAt);
    expect(reviews.map((r) => [r.reviewer, r.verdict])).toEqual([
      ["tech-lead", "request_changes"],
      ["tech-lead", "approve"],
    ]);
    expect(reviews.every((r) => r.reviewer !== cr.author)).toBe(true);
    // The approval binds to the landed head; the rejection to the first one.
    expect(reviews[1].diffHash).toBe(cr.headDiffHash);
    expect(reviews[0].diffHash).not.toBe(cr.headDiffHash);
    const [report] = (await h.store.list("testReport")).rows;
    expect(report).toMatchObject({ seat: "qa", diffHash: cr.headDiffHash, newTests: ["test/cli.test.ts"] });
    // Worktree oracle, then the integrated re-verify, both green.
    expect(cr.oracles.map((o) => o.passed)).toEqual([true, true]);
    expect(h.verifies.map((v) => v.purpose)).toEqual(["worktree", "worktree", "tests", "integrated"]);
    expect(h.lander.checkpoints.size).toBe(1);
    expect(h.lander.restores).toEqual([]);

    // Acceptance cites real, passing evidence.
    const ticket = (await h.store.get("ticket", "KX-1"))!;
    expect(ticket.acceptance.every((a) => a.met && a.evidence)).toBe(true);
    expect(ticket.acceptance[2].evidence).toEqual({ kind: "test", name: "test/cli.test.ts", passed: true });

    // Ledger: one row per seat session.
    const ledger = (await h.store.list("ledger")).rows;
    const bySeat = (seat: string) => ledger.filter((l) => l.seat === seat).length;
    expect([
      bySeat("head-of-engineering"),
      bySeat("product-manager"),
      bySeat("engineering-manager"),
      bySeat("engineer-1"),
      bySeat("tech-lead"),
      bySeat("qa"),
      bySeat("release"),
    ]).toEqual([2, 2, 1, 2, 2, 1, 0]);

    // Status report to the CEO, epic closed, worktree GC'd, log intact.
    const memo = (await h.store.list("memo")).rows.find((m) => m.to.kind === "seat" && m.to.seat === "ceo");
    expect(memo?.body).toContain("Shipped --verbose with a test.");
    expect(memo?.body).toContain("KX-1 Add --verbose flag — done");
    expect((await h.store.get("epic", "EP-1"))?.state).toBe("done");
    expect(h.worktrees.released).toEqual(["KX-1"]);
    expect(await h.store.verify()).toMatchObject({ ok: true });
  });

  it("keeps L0 requests on today's fast path with no writes", async () => {
    const h = await harness({});
    const result = await runEpic(h.dep, { message: "Fix the typo in the README" });
    expect(result.kind).toBe("fast_path");
    expect((await h.store.events()).length).toBe(0);
  });

  it("bounces a red integration without touching the user's tree", async () => {
    let red = true;
    const s = scripts({
      // After the bounce the engineer re-verifies the same diff and it is green again.
      "engineer-1": [...scripts()["engineer-1"], json({ summary: "re-ran after the bounce" })],
    });
    const h = await harness(s, {
      integratedPasses: () => {
        const ok = !red;
        red = false;
        return ok;
      },
    });
    const result = await runEpic(h.dep, { message: "Add a --verbose CLI flag with a test." });
    if (result.kind !== "epic") {
      throw new Error("expected an epic");
    }
    // ORG-061: the red integration ran on a queue tree; the user's tree was
    // never written, so there was no checkpoint and nothing to restore.
    expect(h.lander.restores).toEqual([]);
    expect(h.lander.checkpoints.size).toBe(0);
    expect(h.lander.queueTrees).toEqual([{ label: "CR-1", disposed: true }]);
    expect(h.user.get("src/cli.ts")).toBe(CLI_BEFORE);
    const trail = (await stateTrail(h.store, "KX-1")).map(([s]) => s);
    expect(trail).not.toContain("landing");
    const bounce = trail.indexOf("queued");
    expect(trail.slice(bounce, bounce + 2)).toEqual(["queued", "in_progress"]);
    // The author got the verify output as the next session's context.
    const event = (await h.store.history("ticket", "KX-1")).find((e) => e.reason?.startsWith("the integrated tree is red"));
  });

  it("escalates a ticket whose stage throws, and still reports", async () => {
    const h = await harness(scripts());
    const inner = h.dep.verifier;
    h.dep.verifier = {
      verify: async (target) => {
        if (target.purpose === "tests") {
          throw new Error("test runner crashed");
        }
        return inner.verify(target);
      },
    };
    const result = await runEpic(h.dep, { message: "Add a --verbose CLI flag with a test." });
    if (result.kind !== "epic") {
      throw new Error("expected an epic");
    }
    expect(result.tickets[0]).toMatchObject({ id: "KX-1", state: "escalated", stopped: "test runner crashed" });
    expect(h.user.get("src/cli.ts")).toBe(CLI_BEFORE);
    expect(result.report?.markdown).toContain("KX-1 Add --verbose flag — escalated");
    const last = (await h.store.history("ticket", "KX-1")).at(-1)!;
    expect(last).toMatchObject({ actor: "engineering-manager", reason: "test runner crashed" });
  });

  it("leaves criteria open when the PM cites evidence that does not exist", async () => {
    const s = scripts();
    s["product-manager"] = [
      s["product-manager"][0],
      json({
        criteria: [
          { id: "ac-1", met: true, evidence: "ev-3" },
          { id: "ac-2", met: true, evidence: "ev-99" },
          { id: "ac-3", met: true },
        ],
      }),
    ];
    const h = await harness(s);
    const result = await runEpic(h.dep, { message: "Add a --verbose CLI flag with a test." });
    if (result.kind !== "epic") {
      throw new Error("expected an epic");
    }
    const ticket = (await h.store.get("ticket", "KX-1"))!;
    expect(ticket.state).toBe("landed");
    expect(ticket.acceptance.map((a) => a.met)).toEqual([true, false, false]);
    const followUp = (await h.store.get("ticket", "KX-2"))!;
    expect(followUp.acceptance.map((a) => a.text)).toEqual(["HELP mentions --verbose", "a test covers --verbose"]);
    expect(followUp.deps).toEqual(["KX-1"]);
    expect((await h.store.get("epic", "EP-1"))?.state).toBe("open");
  });

  it("sends a flagged change through Security, which code forces to block on a high finding (ORG-100)", async () => {
    const s = scripts({
      "engineer-1": [
        // Session 1: the flag, HELP, the test, and a child_process import (a security trigger).
        call(editFileTool.function.name, {
          filepath: "src/cli.ts",
          edits: [
            { old_string: "export function parseArgs", new_string: 'import { execSync } from "node:child_process";\nexport function parseArgs' },
            { old_string: "{ help: boolean }", new_string: "{ help: boolean; verbose: boolean }" },
            { old_string: 'help: argv.includes("--help") }', new_string: 'help: argv.includes("--help"), verbose: argv.includes("--verbose") }' },
            { old_string: '"usage: tool [--help]"', new_string: '"usage: tool [--help] [--verbose]"' },
          ],
        }),
        call(editFileTool.function.name, {
          filepath: "test/cli.test.ts",
          old_string: 'toBe(true));\n',
          new_string: 'toBe(true));\ntest("--verbose", () => expect(parseArgs(["--verbose"]).verbose).toBe(true));\n',
        }),
        json({ summary: "Added --verbose." }),
        // Session 2: drop the import Security flagged.
        call(editFileTool.function.name, { filepath: "src/cli.ts", old_string: 'import { execSync } from "node:child_process";\n', new_string: "" }),
        json({ summary: "Removed the unused child_process import." }),
      ],
      "tech-lead": [json({ verdict: "approve", summary: "ok", findings: [] }), json({ verdict: "approve", summary: "ok", findings: [] })],
      qa: [json({ verdict: "pass", summary: "covered" }), json({ verdict: "pass", summary: "covered" })],
      security: [
        // "approve" with a high finding: code turns it into a block.
        json({
          verdict: "approve",
          summary: "An unused process-exec import widens what this module can do.",
          findings: [{ file: "src/cli.ts", line: 1, severity: "high", message: "child_process imported in the arg parser; remove it" }],
          fixTickets: [
            { title: "Audit process execution in src", description: "Check other modules.", acceptance: [], scope: ["src/**"], finding: 0 },
            { title: "Cites nothing", scope: ["src/**"], finding: 7 },
          ],
        }),
      ],
    });
    const h = await harness(s);
    await runEpic(h.dep, { message: "Add a --verbose CLI flag with a test." });
    const trail = (await stateTrail(h.store, "KX-1")).map(([state, actor]) => `${state}:${actor}`);
    expect(trail).toContain("security_review:qa");
    expect(trail).toContain("changes_requested:security");
    // After the fix no trigger fires, so QA queues it directly.
    expect(trail.slice(trail.indexOf("changes_requested:security"))).toContain("queued:qa");
    expect(trail).toContain("landed:release");
    const reviews = (await h.store.list("review")).rows.filter((r) => r.reviewer === "security");
    expect(reviews).toHaveLength(1);
    expect(reviews[0]).toMatchObject({ verdict: "request_changes", findings: [{ severity: "major", file: "src/cli.ts" }] });
    const fixes = (await h.store.list("ticket")).rows.filter((t) => t.reporter === "security");
    expect(fixes.map((t) => [t.title, t.type, t.priority, t.risk, t.state, t.epicId])).toEqual([["Security: Audit process execution in src", "bug", "P2", "L3", "triaged", undefined]]);
    expect(h.user.get("src/cli.ts")).toBe(CLI_AFTER);
    expect(await h.store.verify()).toMatchObject({ ok: true });
  });
});
