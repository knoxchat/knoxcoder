/**
 * The department runtime for one workspace: store, chart, ownership, ports,
 * and the seat runner, in one object the rituals and stages share.
 *
 * Staffing is code: `pickSeat` chooses by role, excludes seats the rule
 * forbids (an author never reviews its own change), and breaks ties by
 * open-ticket load, then seat id. No model picks a seat.
 */

import type { ContextItem, Tool, ToolExtras } from "..";
import { callTool } from "../tools/callTool";
import { withIdePorts } from "../tools/toolPorts";
import type { ToolPolicyNarrowing } from "../tools/toolPolicy";
import type { OrgChart, StaffedSeat } from "./orgChart";
import { seatOrgTools } from "./orgTools";
import type { OwnershipMap } from "./ownership";
import type { DependencyAuditor } from "./dependencies";
import { dossierSections } from "./dossier";
import type { OrgHookRunner } from "./hooks";
import { seatMemoryBlock, type OrgMemoryPort } from "./memory";
import type { GitHostedSettings } from "./gitHosted";
import type { MergeQueueOptions } from "./mergeQueue";
import type { OrgRecipePort } from "./recipes";
import type { OrgLander, OrgVerifier } from "./ports";
import { assessRisk, maxRisk } from "./risk";
import { changeSecurityTriggers } from "./security";
import type { SeatOutputName } from "./outputs";
import { carriedHandoff, sessionHandoffReason, writeCodeHandoff } from "./handoff";
import { runSeatSession, type SeatSessionInput, type SeatSessionResult } from "./seat";
import type { TicketRounds } from "./rounds";
import type { OrgStore } from "./store/orgStore";
import type { Handoff, OrgRole, Rfc, Ticket } from "./types";
import type { WorkflowEnv } from "./workflow";
import type { TicketWorktree, TicketWorktreeManager } from "./worktrees";

export interface SeatRunRequest<N extends SeatOutputName> {
  seatId: string;
  task: string;
  output: N;
  ticket?: Ticket;
  /** The ticket worktree: the seat's IDE and its only write root. */
  worktree?: TicketWorktree;
  sections?: { title: string; body: string }[];
  adrs?: Rfc[];
  handoff?: Handoff;
  memory?: string;
  /** ORG-184: what to recall for a session without a ticket (the request text). */
  memoryQuery?: string;
  epicId?: string;
  maxSteps?: number;
}

export type SeatRunner = <N extends SeatOutputName>(req: SeatRunRequest<N>) => Promise<SeatSessionResult<N>>;

export interface Department {
  store: OrgStore;
  chart: OrgChart;
  ownership: OwnershipMap;
  env: WorkflowEnv;
  runSeat: SeatRunner;
  worktrees: TicketWorktreeManager;
  verifier: OrgVerifier;
  lander: OrgLander;
  now: () => number;
  /** Progress lines (jobs panel, logs). */
  log: (line: string) => void;
  /** Merge queue knobs (ORG-062). Default: batches of 4. */
  queue?: MergeQueueOptions;
  /** Institutional memory (ORG-080). Absent = seats get no memory section. */
  memory?: OrgMemoryPort;
  /** Verified recipes as playbooks (ORG-083). Absent = none. */
  recipes?: OrgRecipePort;
  /** ORG-187: `knoxchat.org.recipeReplay` is on. */
  recipeReplay?: boolean;
  /** ORG-193: what each ticket's checkout held at every head. Absent = not kept. */
  rounds?: TicketRounds;
  /** Dependency audits for the security review (ORG-101). Absent = not audited (licenses still checked). */
  dependencyAuditor?: DependencyAuditor;
  /** Workspace hooks for PreLand (ORG-104). Notifications attach to the store instead (`attachOrgHooks`). */
  hooks?: OrgHookRunner;
  /** The user's workspace root (release version, docs checks). Absent = those rituals skip. */
  workspaceDir?: string;
  /**
   * ORG-153: proves the workspace can be verified before a run spends
   * tokens. Throws `PreflightError` when the run must not start. Absent = not
   * checked (in-memory evals).
   */
  preflight?: () => Promise<void>;
  /** ORG-146: `knoxchat.org.gitHosted` is on. Absent = local mode (no PR proposals). */
  gitHosted?: GitHostedSettings;
  /**
   * ORG-141: the other repos (workspace roots) this org spans, by id. The
   * fields above are the primary repo's. A ticket with `repo` runs on that
   * repo's worktrees, verifier, lander, and merge queue (`forRepo`).
   */
  repos?: Readonly<Record<string, RepoPorts>>;
  /** ORG-141: set on the copy `forRepo` returns; the merge queue and tree lock are per repo. */
  repo?: string;
}

/** One repo's side-effect ports (ORG-141). */
export interface RepoPorts {
  worktrees: TicketWorktreeManager;
  verifier: OrgVerifier;
  lander: OrgLander;
  workspaceDir?: string;
}

const repoDeps = new WeakMap<Department, Map<string, Department>>();
const rootDeps = new WeakMap<Department, Department>();

/**
 * The department as one repo sees it (ORG-141): that repo's worktrees,
 * verifier, lander, and workspace dir; the same store, chart, seats, and
 * ledger. Cached per (department, repo) so the merge queue batches lanes of
 * the same repo together. No repo (or the primary) = `dep` itself.
 */
export function forRepo(dep: Department, repo: string | undefined): Department {
  const root = dep.repo === undefined ? dep : (rootDeps.get(dep) ?? dep);
  if (!repo) {
    return root;
  }
  const ports = root.repos?.[repo];
  if (!ports) {
    throw new Error(`no repo ${repo} in this workspace`);
  }
  let byRepo = repoDeps.get(root);
  if (!byRepo) {
    byRepo = new Map();
    repoDeps.set(root, byRepo);
  }
  let scoped = byRepo.get(repo);
  if (!scoped) {
    scoped = { ...root, ...ports, workspaceDir: ports.workspaceDir, repo, gitHosted: undefined };
    rootDeps.set(scoped, root);
    byRepo.set(repo, scoped);
  }
  return scoped;
}

/** Ids of the non-primary repos this department spans, sorted. */
export function repoIds(dep: Pick<Department, "repos">): string[] {
  return Object.keys(dep.repos ?? {}).sort();
}

export function staffedSeat(chart: OrgChart, seatId: string): StaffedSeat {
  const staffed = chart.seats.find((s) => s.seat.id === seatId);
  if (!staffed) {
    throw new Error(`no seat ${seatId} in the org chart`);
  }
  return staffed;
}

export function seatsWithRole(chart: OrgChart, role: OrgRole): StaffedSeat[] {
  // ORG-142 / ORG-144: a candidate charter is never staffed on real tickets.
  return chart.seats.filter((s) => s.charter.role === role && s.seat.holder === "agent" && !s.charter.candidate);
}

/** Role lookup, owners, and the security rule, from the chart. */
export function workflowEnvFor(chart: OrgChart, ownership: OwnershipMap): WorkflowEnv {
  const roles = new Map(chart.seats.map((s) => [s.seat.id, s.charter.role] as const));
  const roleOf = (seat: string) => roles.get(seat);
  return {
    roleOf,
    ownersOf: (paths) =>
      [...ownership.ownersOf(paths).owners.values()]
        .map((o) => o.seat)
        .filter((s): s is string => Boolean(s) && roleOf(s!) === "tech-lead"),
    // ORG-100: L3 by the risk rules, or any security trigger on the change's paths and added lines.
    securityRequired: (ticket, cr) =>
      maxRisk(
        ticket.risk,
        cr ? assessRisk({ paths: Object.keys(cr.diffstat), riskyPaths: chart.riskyPaths }).level : undefined,
      ) === "L3" || changeSecurityTriggers(ticket, cr, chart.riskyPaths).required,
  };
}

/**
 * Pick a seat for a role. `exclude` seats never get it (authors, the
 * assignee). Lowest open load wins, then seat id, so the choice is stable.
 */
export async function pickSeat(
  dep: Pick<Department, "chart" | "store">,
  role: OrgRole,
  options: { exclude?: readonly string[]; prefer?: readonly string[] } = {},
): Promise<StaffedSeat | undefined> {
  const exclude = new Set(options.exclude ?? []);
  const candidates = seatsWithRole(dep.chart, role).filter((s) => !exclude.has(s.seat.id));
  if (!candidates.length) {
    return undefined;
  }
  for (const id of options.prefer ?? []) {
    const hit = candidates.find((c) => c.seat.id === id);
    if (hit) {
      return hit;
    }
  }
  const open = (
    await dep.store.list("ticket", {
      states: ["ready", "in_progress", "in_review", "changes_requested", "approved", "qa", "queued"],
    })
  ).rows;
  const load = (seat: string) => open.filter((t) => t.assignee === seat).length;
  return [...candidates].sort((a, b) => load(a.seat.id) - load(b.seat.id) || a.seat.id.localeCompare(b.seat.id))[0];
}

/** The session gate a seat's non-org tool calls go through. */
export type SeatGate = (
  tool: Tool,
  args: Record<string, unknown>,
  call: { extras: ToolExtras; narrowing: ToolPolicyNarrowing; roots: readonly string[] },
) => Promise<ContextItem[]>;

/** Default gate: `callTool` with full middleware and the seat narrowing layer. */
export function callToolGate(middleware: Record<string, unknown> = {}): SeatGate {
  return (tool, args, call) =>
    callTool(tool, args, { ...call.extras, tool }, {
      ...middleware,
      workspaceDirs: call.roots.length ? [...call.roots] : undefined,
      policyNarrowing: call.narrowing,
    });
}

export interface SeatRunnerOptions {
  chart: OrgChart;
  store: OrgStore;
  env: WorkflowEnv;
  /** Session catalog (already filtered by the permission mode). */
  catalog: Tool[];
  /**
   * Model + base IDE per seat session (`ide` is replaced by the ticket
   * worktree's). Gets the request so staffing can pick a model per ticket
   * (ORG-085).
   */
  extrasFor: (seat: StaffedSeat, req: SeatRunRequest<SeatOutputName>) => ToolExtras | Promise<ToolExtras>;
  gate?: SeatGate;
  home?: string;
  now?: () => number;
  /** Scoped memory for each seat session that names a ticket (ORG-080). */
  memory?: OrgMemoryPort;
  /** File dossiers for ticket sessions (ORG-082). Absent = none. */
  ownership?: OwnershipMap;
  /** Each loop step of each seat (jobs panel, eval traces). */
  onSeatStep?: (seatId: string, step: Parameters<NonNullable<SeatSessionInput["onStep"]>>[0]) => void;
  /** @internal Tests. */
  runLoop?: SeatSessionInput["runLoop"];
}

/** Sessions that work on code get file dossiers. */
const DOSSIER_OUTPUTS: ReadonlySet<SeatOutputName> = new Set<SeatOutputName>(["rfc", "change_request", "review", "test_report", "security_review"]);

export function createSeatRunner(options: SeatRunnerOptions): SeatRunner {
  const gate = options.gate ?? callToolGate();
  const teams = options.chart.teams.map((t) => t.id);
  return async (req) => {
    const staffed = staffedSeat(options.chart, req.seatId);
    if (staffed.seat.holder !== "agent") {
      throw new Error(`seat ${req.seatId} is held by a person; the dispatcher waits for them`);
    }
    if (staffed.charter.candidate) {
      throw new Error(`seat ${req.seatId} holds the candidate charter ${staffed.charter.name}; it is not staffed until the CEO promotes it`);
    }
    const base = await options.extrasFor(staffed, req as SeatRunRequest<SeatOutputName>);
    // Every port follows the worktree: file, shell, search, and git calls of
    // a seat must never reach the user's tree through a port bound to it.
    const extras: ToolExtras = req.worktree ? { ...base, ...withIdePorts(req.worktree.ide) } : base;
    const roots = req.worktree ? [req.worktree.path] : [];
    const org = seatOrgTools({
      store: options.store,
      seat: staffed.seat,
      charter: staffed.charter,
      env: options.env,
      teams,
      riskyPaths: options.chart.riskyPaths,
      ticketId: req.ticket?.id,
      now: options.now,
    });
    // ORG-066: a session starts from its predecessor's Handoff, not a transcript.
    const handoff = req.handoff ?? (req.ticket ? await carriedHandoff(options.store, req.ticket.id, req.seatId).catch(() => undefined) : undefined);
    const recalled = req.memory === undefined ? await seatMemoryBlock(options.memory, staffed, req.ticket, { query: req.memoryQuery }) : undefined;
    // ORG-082: what the department knows about the files this ticket touches.
    const dossiers =
      req.ticket && options.ownership && DOSSIER_OUTPUTS.has(req.output)
        ? await dossierSections({ store: options.store, ownership: options.ownership, memory: options.memory }, req.ticket)
        : [];
    const lastTools: string[] = [];
    const result = await runSeatSession({
      seat: staffed.seat,
      charter: staffed.charter,
      ticket: req.ticket,
      task: req.task,
      output: req.output,
      adrs: req.adrs,
      handoff,
      sections: [...(req.sections ?? []), ...dossiers],
      memory: req.memory ?? recalled?.text,
      memoryIds: [...(recalled?.ids ?? []), ...dossiers.flatMap((d) => d.memories)],
      catalog: options.catalog,
      extras,
      roots,
      home: options.home,
      executeTool: (tool, args, g) => gate(tool, args, { extras, narrowing: g.narrowing, roots }),
      orgTools: org,
      maxSteps: req.maxSteps,
      store: options.store,
      epicId: req.epicId,
      now: options.now,
      runLoop: options.runLoop,
      onStep: (step) => {
        const names = step.toolCalls.map((c) => c.name);
        if (names.length) {
          lastTools.splice(0, lastTools.length, ...names);
        }
        options.onSeatStep?.(req.seatId, step);
      },
    });
    const reason = req.ticket ? sessionHandoffReason(result, staffed.charter.budgetDefault.tokens) : undefined;
    if (reason && req.ticket) {
      await writeCodeHandoff(
        { store: options.store, chart: options.chart, now: options.now ?? Date.now },
        {
          ticketId: req.ticket.id,
          reason,
          from: req.seatId,
          lastProgress: `${result.steps} steps (${req.output})${lastTools.length ? `; last tools: ${lastTools.join(", ")}` : ""}`,
          gotchas: result.ok ? [] : [result.error],
        },
      ).catch(() => undefined);
    }
    return result;
  };
}
