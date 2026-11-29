/**
 * Department bench harness (ORG-120): one scripted epic over the real
 * stack (loop, `callTool` middleware, seat policy, sqlite store, guards,
 * stages, dispatcher, merge queue, design review), with a responder model
 * that answers every seat from what that seat is shown and from the
 * ticket's worktree, never from a fixed turn order.
 *
 * An epic spec says what the CEO asks, what the PM plans, what the engineer
 * writes per session, and what the reviewers, QA, and Security object to.
 * Code does the rest, and `measureEpic` (ORG-121) scores the record. The
 * CEO acts only through the inbox: L3 RFCs are approved with the board's
 * `approveRfc` action, then `continueEpic` picks the epic up.
 *
 * The live bench (ORG-122) runs the same specs with real models in place of
 * the responder; see `liveBench.ts`.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import * as YAML from "yaml";

import type { ChatMessage, Tool, ToolExtras } from "../..";
import { createNewFileTool, editFileTool, readFileTool } from "../../tools/index";
import { withIdePorts } from "../../tools/toolPorts";
import { resetGlobalWorkPool } from "../../tools/subagent/workPool";
import type { ScriptedTurn } from "../harness";
import { applyCeoAction } from "../../org/board";
import { loadBenchInput, measureEpic, type EpicMetrics, type SeededBug } from "../../org/benchMetrics";
import { callToolGate, createSeatRunner, workflowEnvFor, type Department } from "../../org/department";
import { resetMergeQueues } from "../../org/mergeQueue";
import { buildOrgChart, withPresetCharters, type OrgPreset } from "../../org/orgChart";
import { OwnershipMap } from "../../org/ownership";
import type { PlanTicket } from "../../org/outputs";
import { hireOrgYaml, type FailureClass } from "../../org/hiring";
import { loadBuiltinCharters, parseCharter } from "../../org/roles/charter";
import { continueEpic, runEpic, type RunEpicResult } from "../../org/runEpic";
import { openOrgStore, type OrgStore } from "../../org/store/orgStore";
import { CEO_SEAT_ID, type RiskLevel } from "../../org/types";
import { createMemoryIde, createMemoryLander, createMemoryWorktrees, createPredicateVerifier, USER_ROOT, type Files, type MemoryWorktrees } from "./fixtures";

export interface BenchCall {
  name: string;
  args: Record<string, unknown>;
}

export interface SeatView {
  ticket: string;
  /** The ticket worktree as the seat sees it. */
  files: Files;
  /** 1-based engineer session number on this ticket. */
  session: number;
}

export interface BenchFinding {
  file: string;
  line?: number;
  severity: "blocker" | "major" | "minor" | "nit";
  message: string;
}

export interface BenchEpicSpec {
  id: string;
  /** Epic category (feature, bug with repro, …). */
  label: string;
  message: string;
  preset?: OrgPreset;
  files: Record<string, string>;
  /** The PM's plan. */
  tickets: PlanTicket[];
  /** Edits for one engineer session; [] = nothing to change. */
  engineer: (view: SeatView) => BenchCall[];
  /** Tech Lead findings on the current head; [] = approve. */
  review?: (view: SeatView) => BenchFinding[];
  /** QA rejection reason; undefined = pass. */
  qa?: (view: SeatView) => string | undefined;
  /** Interfaces the RFC author names (ORG-147: an approved RFC with interfaces files a contract ticket). */
  rfcInterfaces?: string[];
  /** Architect findings on RFC-n (design review); [] = approve. Default: approve. */
  rfcReview?: (rfcNumber: number) => BenchFinding[];
  /** Security findings (critical / high block); [] = approve. */
  security?: (view: SeatView) => { file: string; severity: "critical" | "high" | "medium" | "low"; message: string }[];
  /** The test suite, as a predicate over a tree. */
  green: (read: (rel: string) => string | undefined) => boolean;
  /** Bugs the scripted engineer plants on purpose (review / QA must catch them). */
  seeded?: (ids: string[]) => SeededBug[];
  /** The user edits their tree while the department works (first integration). */
  userEdit?: (user: Files) => void;
  expect: {
    level: RiskLevel;
    /** Final bytes, or undefined = the file must not exist. */
    final: Record<string, string | undefined>;
  };
}

export interface BenchRun {
  spec: BenchEpicSpec;
  result: Extract<RunEpicResult, { kind: "epic" }>;
  metrics: EpicMetrics;
  user: Files;
  store: OrgStore;
  dep: Department;
  toolErrors: string[];
  /** CEO inbox actions taken (RFC ids approved). */
  ceoApprovals: string[];
  /** Release bounce reasons per ticket. */
  bounces: Map<string, string[]>;
  /** The user's tree after every land, and whether it was green. */
  afterLands: boolean[];
  writesOutsideWorktrees: string[];
  cleanup: () => Promise<void>;
}

const text = (m: ChatMessage | undefined) => (typeof m?.content === "string" ? m.content : JSON.stringify(m?.content ?? ""));
const json = (value: unknown): ScriptedTurn => ({ content: `\`\`\`json\n${JSON.stringify(value)}\n\`\`\`` });

/** A model that answers each request from the request itself. */
export function responder(answer: (messages: ChatMessage[], tools: boolean) => ScriptedTurn, model = "bench-responder") {
  let n = 0;
  return {
    streamChat: async function* (messages: ChatMessage[], signal: AbortSignal, options?: { tools?: Tool[] }) {
      if (signal.aborted) {
        return;
      }
      const turn = answer(messages, Boolean(options?.tools?.length));
      n++;
      yield {
        role: "assistant" as const,
        content: turn.content ?? "",
        ...(turn.toolCalls?.length && options?.tools?.length
          ? {
              toolCalls: turn.toolCalls.map((c, index) => ({
                id: `b-${n}-${index}`,
                type: "function" as const,
                index,
                function: { name: c.name, arguments: JSON.stringify(c.args) },
              })),
            }
          : {}),
      };
    },
    model,
    title: model,
  };
}

function ticketOf(messages: ChatMessage[]): string | undefined {
  const data = messages.map(text).join("\n");
  return /### Ticket\n[^\n]*?(KX-\d+)/.exec(data)?.[1] ?? /\b(KX-\d+)\b/.exec(data)?.[1];
}

/** Engineer edit helpers for specs. */
export const edit = (filepath: string, old_string: string, new_string: string): BenchCall => ({
  name: editFileTool.function.name,
  args: { filepath, old_string, new_string },
});
export const create = (filepath: string, contents: string): BenchCall => ({
  name: createNewFileTool.function.name,
  args: { filepath, contents },
});

export interface BenchRunOptions {
  /** A real model for every seat (ORG-122). Absent = the scripted responder. */
  llmFor?: (seat: string) => ToolExtras["llm"];
  /**
   * ORG-142: evaluate a candidate specialist staffed: its team owns the
   * class's paths and it is the lead (the charter is treated as active here only).
   */
  hire?: { charterText: string; cls: FailureClass };
  /** ORG-140: the Head of Engineering's roadmap answer. Default: one item, the spec's message. */
  roadmapPlan?: unknown;
  /** org.yaml text for the chart (ORG-145 human seats). Default: the preset. */
  orgYaml?: string;
}

/** A scripted department over the spec's tree, before any epic runs (ORG-140 / ORG-147 tests reuse it). */
export interface BenchDepartment {
  dep: Department;
  store: OrgStore;
  user: Files;
  toolErrors: string[];
  afterLands: boolean[];
  /** Every head a seat produced, by the first 12 hex of its hash. */
  patches: Map<string, string>;
  writes: string[];
  cleanup: () => Promise<void>;
}

export async function createBenchDepartment(spec: BenchEpicSpec, options: BenchRunOptions = {}): Promise<BenchDepartment> {
  let depRef: Department | undefined;
  resetMergeQueues();
  resetGlobalWorkPool();
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), `knox-org-bench-${spec.id}-`));
  let clock = 1_700_000_000_000;
  const now = () => (clock += 1_000);
  const store = await openOrgStore({ workspaceDir: USER_ROOT, globalDir: tmp, now });
  const preset = spec.preset ?? "standard";
  let charters = withPresetCharters(loadBuiltinCharters(), preset);
  let orgYaml: unknown;
  if (options.hire) {
    const parsed = parseCharter(options.hire.charterText.replace(/^status:\s*candidate\s*$/m, "status: active"), "bench-hire.md", "workspace");
    if (!parsed.ok) {
      throw new Error(`hire: ${parsed.error}`);
    }
    charters = { ...charters, charters: new Map([...charters.charters, [parsed.charter.name, parsed.charter]]) };
    const base = buildOrgChart(undefined, charters, { preset });
    if (!base.ok) {
      throw new Error(JSON.stringify(base.errors));
    }
    orgYaml = YAML.parse(hireOrgYaml(base.chart, undefined, parsed.charter.name, options.hire.cls));
  }
  if (options.orgYaml) {
    orgYaml = YAML.parse(options.orgYaml);
  }
  const built = buildOrgChart(orgYaml, charters, { preset });
  if (!built.ok) {
    throw new Error(JSON.stringify(built.errors));
  }
  const chart = built.chart;
  const ownership = OwnershipMap.fromChart(chart);
  const env = workflowEnvFor(chart, ownership);
  const user: Files = new Map(Object.entries(spec.files));
  const writes: string[] = [];
  const userIde = createMemoryIde(USER_ROOT, user, writes);
  const worktrees = createMemoryWorktrees(user, writes);
  // Every head a seat produced, by hash: GC removes superseded patch files before the bench reads them.
  const patches = new Map<string, string>();
  const innerCapture = worktrees.capture.bind(worktrees);
  worktrees.capture = async (wt) => {
    const c = await innerCapture(wt);
    patches.set(c.diffHash.slice(0, 12), c.patch);
    return c;
  };
  // ORG-141: a ticket in another repo has its worktree in that repo's manager.
  const otherTree = (id: string) =>
    Object.values(depRef?.repos ?? {})
      .map((p) => (p.worktrees as Partial<MemoryWorktrees>).trees?.get(id)?.files)
      .find(Boolean);
  const files = (id: string) => worktrees.trees.get(id)?.files ?? otherTree(id) ?? new Map(user);
  const sessions = new Map<string, number>();

  const verifier = createPredicateVerifier("npm test", async (read) => {
    const cache = new Map<string, string | undefined>();
    for (const p of new Set([...user.keys(), ...Object.keys(spec.expect.final)])) {
      cache.set(p, await read(p));
    }
    return spec.green((p) => (cache.has(p) ? cache.get(p) : undefined));
  });

  const lander = createMemoryLander(user, userIde);
  if (spec.userEdit) {
    const inner = lander.queueTree.bind(lander);
    let edited = false;
    lander.queueTree = async (label) => {
      if (!edited) {
        edited = true;
        spec.userEdit!(user);
      }
      return inner(label);
    };
  }
  const afterLands: boolean[] = [];
  const innerWrite = lander.write.bind(lander);
  lander.write = async (changes) => {
    const r = await innerWrite(changes);
    afterLands.push(spec.green((p) => user.get(p)));
    return r;
  };

  const seatTurn = (seat: string, messages: ChatMessage[]): ScriptedTurn => {
    const system = text(messages[0]);
    const data = messages.map(text).join("\n");
    const afterTools = messages.at(-1)?.role === "tool";
    const id = ticketOf(messages);
    const view = (): SeatView => ({ ticket: id ?? "", files: files(id ?? ""), session: sessions.get(id ?? "") ?? 0 });
    if (system.includes('"milestones": [')) {
      return json(options.roadmapPlan ?? { title: spec.label, milestones: [{ title: spec.label, items: [{ title: spec.label, intent: spec.message }] }] });
    }
    if (system.includes('"successMetric"?')) {
      return json({ title: spec.message.slice(0, 80), successMetric: "every ticket lands green" });
    }
    if (system.includes('"risks": string[]')) {
      return json({ summary: `${spec.label}: done.`, risks: [], asks: [] });
    }
    if (system.includes('{"tickets": [{"title"')) {
      return json({ tickets: spec.tickets });
    }
    if (system.includes('{"tickets": [{"index"')) {
      return json({ tickets: spec.tickets.map((_, index) => ({ index, estimate: 2 })) });
    }
    if (system.includes('"problem": string')) {
      return json({
        title: `Design for ${id}`,
        problem: `What ${id} changes and why it needs a design first.`,
        options: [
          { title: "Smallest change in place", summary: "Edit the files in scope only." },
          { title: "New layer", summary: "More code, no benefit here." },
        ],
        recommendation: "Smallest change in place",
        ...(spec.rfcInterfaces?.length ? { interfaces: spec.rfcInterfaces } : {}),
      });
    }
    if (system.includes('"rootCause"')) {
      return json({ summary: "postmortem", rootCause: "a gap in the tests", contributingFactors: [], actionItems: [] });
    }
    if (system.includes('"actionItems"')) {
      return json({ summary: "retro", actionItems: [], charterRules: [] });
    }
    if (system.includes('"highlights"')) {
      return json({ summary: spec.label, highlights: [] });
    }
    if (system.includes('{"entries"')) {
      return json({ entries: [] });
    }
    if (system.includes('"verdict": "approve"|"block"')) {
      const findings = spec.security?.(view()) ?? [];
      return json({ verdict: findings.length ? "block" : "approve", summary: findings.length ? "blocked" : "no findings", findings });
    }
    if (system.includes('"verdict": "approve"|"request_changes"')) {
      const rfcN = /RFC RFC-(\d+) by /.exec(data)?.[1];
      if (rfcN) {
        const findings = spec.rfcReview?.(Number(rfcN)) ?? [];
        return json(findings.length ? { verdict: "request_changes", summary: "redesign", findings } : { verdict: "approve", summary: "The smallest design fits.", findings: [] });
      }
      const findings = spec.review?.(view()) ?? [];
      return json(findings.length ? { verdict: "request_changes", summary: "changes needed", findings } : { verdict: "approve", summary: `${id} looks right`, findings: [] });
    }
    if (system.includes('"verdict": "pass"|"reject"')) {
      const reason = spec.qa?.(view());
      return json(reason ? { verdict: "reject", summary: reason, reasons: [reason] } : { verdict: "pass", summary: `${id} covered` });
    }
    if (system.includes('{"criteria": [')) {
      const ev = /\b(ev-\d+): [^\n]*→ pass/.exec(data)?.[1];
      const acs = [...new Set(data.match(/\bac-\d+\b/g) ?? [])];
      return json({ criteria: acs.map((ac) => ({ id: ac, met: Boolean(ev), evidence: ev })) });
    }
    // Engineer (and anyone else with tools): one round of edits per session, then the result.
    if (afterTools || !id || messages.some((m) => m.role === "assistant")) {
      return json({ summary: `${seat}: ${id ?? "no ticket"} done` });
    }
    sessions.set(id, (sessions.get(id) ?? 0) + 1);
    const calls = spec.engineer(view());
    return calls.length ? { toolCalls: calls } : json({ summary: `${seat}: nothing to change on ${id}` });
  };

  const catalog: Tool[] = [readFileTool, editFileTool, createNewFileTool];
  const toolErrors: string[] = [];
  const runSeat = createSeatRunner({
    chart,
    store,
    env,
    catalog,
    now,
    onSeatStep: (seat, step) => {
      for (const r of step.results) {
        if (!r.ok) {
          toolErrors.push(`${seat}: ${r.name}: ${r.error ?? ""}`);
        }
      }
    },
    extrasFor: (s) =>
      ({
        ...withIdePorts(userIde),
        llm: options.llmFor?.(s.seat.id) ?? responder((m) => seatTurn(s.seat.id, m)),
        fetch: async () => new Response(),
        tool: readFileTool,
      }) as unknown as ToolExtras,
    gate: callToolGate({ logging: false, retry: false, timeout: false, circuitBreaker: false }),
  });
  const dep: Department = { store, chart, ownership, env, runSeat, worktrees, verifier, lander, now, log: () => {} };
  depRef = dep;
  const cleanup = async () => {
    await store.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  };
  return { dep, store, user, toolErrors, afterLands, patches, writes, cleanup };
}

export async function runBenchEpic(spec: BenchEpicSpec, options: BenchRunOptions = {}): Promise<BenchRun> {
  const bench = await createBenchDepartment(spec, options);
  const { dep, store, user, toolErrors, afterLands, patches, writes, cleanup } = bench;
  const { chart, ownership, env, now } = dep;
  const first = await runEpic(dep, { message: spec.message });
  if (first.kind !== "epic") {
    await cleanup();
    throw new Error(`${spec.id}: expected an epic, got the fast path`);
  }
  // The CEO's inbox: approve each L3 RFC the Architect approved, then pick the epic up (bounded).
  const ceoApprovals: string[] = [];
  const ctx = { store, chart, ownership, env, now };
  for (let round = 0; round < 3; round++) {
    const waiting = (await store.list("rfc")).rows.filter(
      (r) => r.state === "approved" && r.risk === "L3" && !r.approvals.some((a) => a.seat === CEO_SEAT_ID),
    );
    if (!waiting.length) {
      break;
    }
    for (const r of waiting) {
      const done = await applyCeoAction(ctx, { action: "approveRfc", id: r.id });
      if (!done.ok) {
        throw new Error(`${spec.id}: approveRfc ${r.id}: ${done.error}`);
      }
      ceoApprovals.push(r.id);
    }
    const more = await continueEpic(dep, first.intake.epic.id);
    first.tickets.push(...more.tickets);
    first.report = more.report ?? first.report;
    first.retro = more.retro ?? first.retro;
  }

  const input = await loadBenchInput(store, env.roleOf);
  input.readPatchFile = (p) => patches.get(/-([0-9a-f]{12})\.patch$/.exec(p)?.[1] ?? "");
  const ids = first.planning.tickets.map((t) => t.id);
  const metrics = measureEpic(input, first.intake.epic.id, spec.seeded?.(ids) ?? []);
  const bounces = new Map<string, string[]>();
  for (const id of ids) {
    bounces.set(
      id,
      (await store.history("ticket", id))
        .filter((e) => e.actor === "release" && (e.row as { state?: string } | null)?.state === "in_progress")
        .map((e) => e.reason ?? ""),
    );
  }
  return {
    spec,
    result: first,
    metrics,
    user,
    store,
    dep,
    toolErrors,
    ceoApprovals,
    bounces,
    afterLands,
    writesOutsideWorktrees: writes.filter((w) => w.startsWith(`${USER_ROOT}/`)),
    cleanup,
  };
}
