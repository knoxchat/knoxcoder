/**
 * The live Department for one workspace (ORG-045): real seats over the
 * configured model, git ticket worktrees, the command verifier, and the IDE
 * lander. The scripted eval builds the same `Department` from in-memory ports.
 *
 * Seats cannot ask the CEO anything mid-session (contract I-3). So a tool
 * call that today's single agent would *ask* about in the session's
 * permission mode is refused for a seat, never auto-approved. The CEO is
 * asked exactly when the single agent would ask, by not letting a seat do it
 * (Department mode never bypasses Edits / Auto).
 */

import path from "node:path";

import type { GitHostedSettings } from "./gitHosted";
import { repoIdsFor } from "./multiRepo";
import type { ILLM, IDE, Tool, ToolExtras } from "..";
import {
  isToolAutoApproved,
  normalizePermissionMode,
  resolvePermissionToolName,
  SHELL_CLASS_TOOLS,
  type PermissionMode,
  type ToolSetting,
} from "../agent/permissions";
import { selectAgentTools } from "../tools/catalog";
import { ToolCallError, ToolCallErrorCode } from "../tools/errors";
import type { BoardContext } from "./board";
import { callToolGate, createSeatRunner, type Department, type RepoPorts, type SeatGate } from "./department";
import { seatJobFinished, seatJobProgress, seatJobStarted } from "./jobs";
import { createBrainMemoryPort, filedMemories, type OrgMemoryPort } from "./memory";
import { createBrainRecipePort, type OrgRecipePort } from "./recipes";
import { createStaffing } from "./staffing";
import { createCommandDependencyAuditor } from "./dependencies";
import type { OrgHookRunner } from "./hooks";
import { createCommandVerifier, createIdeLander, type CommandRunner, type TreeKind } from "./ports";
import { PreflightError, runPreflight } from "./preflight";
import { createTicketWorktreeManager, DEFAULT_TREES } from "./ticketTrees";
import { freezeWorkspace, treeStoreAt, treeStoreFor } from "./checkpointTrees";
import { createTicketRounds } from "./rounds";

export interface HostDepartmentOptions {
  ide: IDE;
  workspaceDir: string;
  /** The chat model: every seat's default until tier staffing (ORG-085). */
  llm: ILLM;
  /** A seat's pinned `model:` title, when the config has it. */
  resolveModel?: (title: string) => Promise<ILLM | undefined>;
  tools: Tool[];
  permissionMode?: unknown;
  toolSettings?: Record<string, ToolSetting>;
  board: BoardContext;
  runId: string;
  signal: AbortSignal;
  verifyCommand?: string;
  /** Workspace hooks (PreLand, ORG-104). */
  hooks?: OrgHookRunner;
  log?: (line: string) => void;
  /** @internal Tests: replace the tool gate below the permission check. */
  gate?: SeatGate;
  /** Institutional memory. Default: the Memory Brain (ORG-080). `false` = none. */
  memory?: OrgMemoryPort | false;
  /** ORG-182: the workspace folder as chat turns name it to the Brain, so both share a project. Default: `workspaceDir`. */
  memoryWorkspaceDir?: string;
  /** Staffing draws (ORG-085). Default `Math.random`; tests pass a seeded RNG. */
  rng?: () => number;
  /** Verified recipes as playbooks. Default: the Brain's recipe store (ORG-083). `false` = none. */
  recipes?: OrgRecipePort | false;
  /** ORG-187: replay exact verified recipes in ticket trees. */
  recipeReplay?: boolean;
  /** ORG-146: git-hosted mode is on. */
  gitHosted?: GitHostedSettings;
  /** ORG-141: the other workspace roots (after `workspaceDir`); each becomes a repo the org spans. */
  otherRoots?: readonly string[];
  /**
   * ORG-153: asked when the untouched tree is already red. True starts anyway.
   * Absent = the run does not start (an unattended roadmap tick).
   */
  confirmRedBaseline?: (reason: string) => Promise<boolean>;
  /** @internal Tests: org dir root and command runner. */
  globalDir?: string;
  run?: CommandRunner;
}

/**
 * Tools a seat is offered in this permission mode. Anything that always
 * prompts (shell class outside Auto, ask_user, a disabled tool) is dropped;
 * the per-call check below still runs for argument-dependent asks.
 */
export function seatSessionCatalog(tools: readonly Tool[], mode: PermissionMode, toolSettings: Record<string, ToolSetting> = {}): Tool[] {
  return selectAgentTools([...tools]).filter((tool) => {
    const name = resolvePermissionToolName(tool.function.name);
    const explicit = toolSettings[name] ?? toolSettings[tool.function.name];
    if (explicit === "disabled" || explicit === "allowedWithPermission") {
      return false;
    }
    return !(mode !== "fullAuto" && explicit === undefined && SHELL_CLASS_TOOLS.has(name));
  });
}

/** Refuse what the session would ask about; otherwise run the normal gate. */
export function permissionCheckedGate(inner: SeatGate, mode: PermissionMode, toolSettings: Record<string, ToolSetting> = {}): SeatGate {
  return async (tool, args, call) => {
    const approved = isToolAutoApproved({
      toolName: tool.function.name,
      toolSettings,
      permissionMode: mode,
      args,
      workspaceDirs: call.roots.length ? [...call.roots] : undefined,
    });
    if (!approved) {
      const message = `${tool.function.name} needs the CEO's approval in ${mode === "fullAuto" ? "Auto" : "Edits"} mode, and seats cannot ask. File a decision request instead.`;
      throw new ToolCallError({
        code: ToolCallErrorCode.PERMISSION_DENIED,
        message,
        toolName: tool.function.name,
        retryable: false,
        context: { reason: message },
      });
    }
    return inner(tool, args, call);
  };
}

/**
 * ORG-185: enough of a department to bring the Brain in line with the tree
 * after the user restored a checkpoint. No seats, no model.
 */
export function createReconcileDepartment(options: Pick<HostDepartmentOptions, "ide" | "workspaceDir" | "board" | "memoryWorkspaceDir" | "otherRoots" | "globalDir" | "log">): Department {
  const { store, chart, ownership, env } = options.board;
  const portsFor = (dir: string) => ({ lander: createIdeLander(options.ide, dir, { globalDir: options.globalDir }), workspaceDir: dir });
  const repos = options.otherRoots?.length
    ? Object.fromEntries(repoIdsFor([options.workspaceDir, ...options.otherRoots]).map(({ id, dir }) => [id, portsFor(dir)]))
    : undefined;
  return {
    store,
    chart,
    ownership,
    env,
    ...portsFor(options.workspaceDir),
    repos,
    now: Date.now,
    log: options.log ?? (() => {}),
    memory: createBrainMemoryPort({ workspaceDir: options.memoryWorkspaceDir ?? options.workspaceDir }),
    recipes: createBrainRecipePort(options.memoryWorkspaceDir ?? options.workspaceDir, { landing: { ide: options.ide, root: options.workspaceDir } }),
  } as unknown as Department;
}

/** Async because pinned seat models (`model:` in org.yaml) resolve once, up front. */
export async function createHostDepartment(options: HostDepartmentOptions): Promise<Department> {
  const mode = normalizePermissionMode(options.permissionMode);
  const log = options.log ?? (() => {});
  const { store, chart, ownership, env } = options.board;
  if (!ownership) {
    throw new Error("the department needs an ownership map");
  }
  const catalog = seatSessionCatalog(options.tools, mode, options.toolSettings);
  const pinned = new Map<string, ILLM>();
  // Seat pins, role pins, and every tier's candidates (ORG-085), resolved once.
  const titles = [
    ...chart.seats.map((s) => s.seat.model),
    ...Object.values(chart.models.pins),
    ...Object.values(chart.models.tiers).flat(),
  ].filter((m): m is string => Boolean(m));
  for (const title of new Set(titles)) {
    const llm = await options.resolveModel?.(title).catch(() => undefined);
    if (llm) {
      pinned.set(title, llm);
    } else {
      log(`seat model "${title}" is not configured; those seats use the chat model`);
    }
  }
  const staffing = createStaffing({ store, chart, rng: options.rng ?? Math.random });
  const activeJob = new Map<string, string>();
  const memory = options.memory === false ? undefined : (options.memory ??
    createBrainMemoryPort({
      workspaceDir: options.memoryWorkspaceDir ?? options.workspaceDir,
      filed: async () => filedMemories((await store.list("memo")).rows),
    }));
  const runner = createSeatRunner({
    memory,
    ownership,
    chart,
    store,
    env,
    catalog,
    gate: permissionCheckedGate(options.gate ?? callToolGate(), mode, options.toolSettings),
    extrasFor: async (staffed, req) => {
      const decision = await staffing.decide(staffed, req.ticket).catch(() => undefined);
      const llm = (decision?.model && pinned.get(decision.model)) || options.llm;
      if (decision?.model && pinned.has(decision.model)) {
        log(`${staffed.seat.id}${req.ticket ? ` on ${req.ticket.id}` : ""}: ${decision.model} (${decision.reason})`);
      }
      return {
        ide: options.ide,
        llm,
        fetch: (async () => new Response()) as ToolExtras["fetch"],
        tool: catalog[0] as Tool,
        abortSignal: options.signal,
      };
    },
    onSeatStep: (seatId, step) => {
      const job = activeJob.get(seatId);
      if (job) {
        const tools = step.toolCalls.map((c) => c.name).join(", ");
        seatJobProgress(job, tools ? `tools: ${tools}` : "thinking");
      }
    },
  });
  const runSeat: Department["runSeat"] = async (req) => {
    if (options.signal.aborted) {
      throw new Error("the department run was stopped");
    }
    const job = seatJobStarted(options.runId, req.seatId, req.ticket ? `${req.ticket.id} ${req.output}` : req.output);
    activeJob.set(req.seatId, job);
    try {
      const result = await runner(req);
      seatJobFinished(job, result.ok, result.ok ? undefined : result.error);
      return result;
    } catch (error) {
      seatJobFinished(job, false, error instanceof Error ? error.message : String(error));
      throw error;
    } finally {
      activeJob.delete(req.seatId);
    }
  };
  const setup = chart.worktree ?? {};
  const trees: TreeKind = setup.trees ?? DEFAULT_TREES;
  const common = { setup, globalDir: options.globalDir, run: options.run, signal: options.signal };
  const portsFor = (dir: string, command?: string): RepoPorts => ({
    worktrees: createTicketWorktreeManager(trees, { ide: options.ide, workspaceDir: dir, ...common }),
    verifier: createCommandVerifier({ command, run: options.run, signal: options.signal }),
    lander: createIdeLander(options.ide, dir, { ...common, trees }),
    workspaceDir: dir,
  });
  const primary = portsFor(options.workspaceDir, options.verifyCommand);
  // ORG-141: every other root gets its own worktrees, verify command (detected there), and lander.
  const repos = options.otherRoots?.length
    ? Object.fromEntries(repoIdsFor([options.workspaceDir, ...options.otherRoots]).map(({ id, dir }) => [id, portsFor(dir)]))
    : undefined;
  const preflight = async () => {
    for (const ports of [primary, ...Object.values(repos ?? {})]) {
      const r = await runPreflight({ root: ports.workspaceDir!, lander: ports.lander, verifier: ports.verifier, config: JSON.stringify([options.verifyCommand, setup]), checkpointTrees: trees === "checkpoint" ? { fingerprint: async () => (await freezeWorkspace(treeStoreFor({ ide: options.ide, workspaceDir: ports.workspaceDir!, globalDir: options.globalDir }), ports.workspaceDir!)).hash } : undefined });
      if (options.signal.aborted) {
        throw new Error("the department run was stopped");
      }
      if (!r.ok && !(r.red && (await options.confirmRedBaseline?.(r.reason)))) {
        throw new PreflightError(r.reason);
      }
    }
  };
  return {
    store,
    chart,
    ownership,
    env,
    runSeat,
    worktrees: primary.worktrees,
    verifier: primary.verifier,
    preflight,
    dependencyAuditor: createCommandDependencyAuditor(),
    hooks: options.hooks,
    workspaceDir: options.workspaceDir,
    gitHosted: options.gitHosted,
    repos,
    lander: primary.lander,
    now: Date.now,
    log,
    memory,
    recipes: options.recipes === false ? undefined : (options.recipes ??
      createBrainRecipePort(options.memoryWorkspaceDir ?? options.workspaceDir, { landing: { ide: options.ide, root: options.workspaceDir } })),
    recipeReplay: options.recipeReplay,
    rounds: createTicketRounds(treeStoreAt(path.join(path.dirname(store.info.path), "trees"), options.ide)),
  };
}
