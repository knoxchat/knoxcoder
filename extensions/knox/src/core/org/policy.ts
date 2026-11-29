/**
 * Seat policy (ORG-009): role tool ceilings and write scope.
 *
 * A seat's effective permissions are the intersection of:
 *  1. the session's tool catalog and permission mode (unchanged, upstream),
 *  2. the charter `tools` allowlist and read-only flag,
 *  3. the charter's effective `writeScope` and write authority,
 *  4. the ticket's scope paths and worktree root.
 *
 * Everything here can only remove a tool or deny a call (contract I-4):
 *  - `seatToolCatalog` filters the session's catalog, so it is a subset.
 *  - `seatPolicyNarrowing` plugs into `evaluateToolPolicy` as its
 *    `narrowing` layer, whose `allow` is ignored by construction.
 *
 * Separation-of-duties rules about *org actions* (who may approve, land,
 * open an RFC) are checked by `assertOrgAction` here and by workflow guards
 * (ORG-023), never by a model.
 */

import path from "path";

import type { Tool } from "..";
import { BuiltInToolNames } from "../tools/builtIn";
import { extractWriteTargets } from "../tools/commandGuard";
import {
  isMutatingPathTool,
  isPathOutsideWorkspace,
  normalizePolicyPath,
  type PolicyDecision,
  type ToolPolicyNarrowing,
} from "../tools/toolPolicy";
import { pathMatchesGlob } from "./ownership";
import {
  charterCan,
  ROLE_WRITE_CEILING,
  type Charter,
  type OrgAction,
} from "./roles/charter";
import type { TicketState } from "./types";

/** Seats never spawn or interrupt the CEO directly (contract I-3). */
export const SEAT_BLOCKED_TOOLS: ReadonlySet<string> = new Set<string>([
  BuiltInToolNames.Task,
  BuiltInToolNames.AskUser,
]);

/** Shell-class tools: they can write anywhere the process can. */
const COMMAND_TOOLS: ReadonlySet<string> = new Set<string>([
  BuiltInToolNames.RunTerminalCommand,
  BuiltInToolNames.PtyStart,
  BuiltInToolNames.PtySend,
]);

/** Tools that change git state or land work. Only Release / SRE flows use them. */
const LANDING_TOOLS: ReadonlySet<string> = new Set<string>([
  BuiltInToolNames.GitCommit,
  BuiltInToolNames.WorkspaceCheckpoint,
]);

const MEMORY_READ_ACTIONS: ReadonlySet<string> = new Set(["recall", "search", "build_context"]);

export interface SeatTicketContext {
  id: string;
  type: string;
  state?: TicketState;
  /** Workspace-relative globs. Empty = the seat may not write. */
  scope: readonly string[];
}

export interface SeatPolicyContext {
  charter: Charter;
  /** The ticket the session works on. No ticket = no writes. */
  ticket?: SeatTicketContext;
  /** Roots the seat may write under (the ticket worktree). */
  roots: readonly string[];
  home?: string;
  /** Readonly tool names from the live catalog (`tool.readonly`). */
  readonlyTools?: ReadonlySet<string>;
}

// ---------------------------------------------------------------------------
// Tool catalog

/**
 * The tools a seat sees: the session catalog minus blocked tools, narrowed
 * by the charter allowlist and read-only flag. Always a subset of `catalog`.
 */
export function seatToolCatalog(charter: Charter, catalog: readonly Tool[]): Tool[] {
  const allow = charter.tools ? new Set(charter.tools) : undefined;
  return catalog.filter((tool) => {
    const name = tool.function.name;
    if (SEAT_BLOCKED_TOOLS.has(name)) {
      return false;
    }
    if (allow && !allow.has(name)) {
      return false;
    }
    if (LANDING_TOOLS.has(name) && !charterCan(charter, "land") && !charterCan(charter, "revert")) {
      return false;
    }
    if (charter.readonly) {
      // Memory stays visible for recall; writes are checked per call below.
      return Boolean(tool.readonly) || name === BuiltInToolNames.Memory;
    }
    return true;
  });
}

// ---------------------------------------------------------------------------
// Write scope

type WriteKind = "tests" | "docs" | "code";

const TEST_GLOBS = ROLE_WRITE_CEILING.qa ?? [];
const DOC_GLOBS = ROLE_WRITE_CEILING.writer ?? [];

export function classifyWrite(relPath: string): WriteKind {
  if (TEST_GLOBS.some((g) => pathMatchesGlob(relPath, g))) {
    return "tests";
  }
  if (DOC_GLOBS.some((g) => pathMatchesGlob(relPath, g))) {
    return "docs";
  }
  return "code";
}

/** Which org action authorises writing this kind of file on this ticket type. */
function writeAllowedByAuthority(charter: Charter, kind: WriteKind, ticketType: string): boolean {
  const role = charter.role;
  // Role-specific contexts: Architect only spikes and interface
  // stubs on a contract ticket (ORG-064); SRE only incidents.
  if (role === "architect") {
    return (
      (ticketType === "spike" && charterCan(charter, "spike.write")) ||
      (ticketType === "contract" && charterCan(charter, "contract.write"))
    );
  }
  if (role === "sre") {
    return ticketType === "incident" && charterCan(charter, "code.write");
  }
  if (charterCan(charter, "code.write")) {
    return true;
  }
  if (kind === "tests") {
    return charterCan(charter, "tests.write");
  }
  if (kind === "docs") {
    return charterCan(charter, "docs.write");
  }
  return false;
}

/**
 * The agent's control plane (ORG-102): org.yaml, charters, ADR mirrors,
 * hooks, custom agents, rules, and skills under `.knoxcoder/`, plus git
 * internals (`.git/hooks` run on commit). Only the CEO changes these,
 * so no seat writes them and the merge queue never lands them,
 * whatever the ticket scope says.
 */
export const SEAT_PROTECTED_GLOBS: readonly string[] = [".knoxcoder/**", ".git", ".git/**", "**/.git", "**/.git/**"];

export function isSeatProtectedPath(relPath: string): boolean {
  const rel = relPath.replace(/\\/g, "/").replace(/^\.\/+/, "");
  const lower = rel.toLowerCase();
  return SEAT_PROTECTED_GLOBS.some((g) => pathMatchesGlob(lower, g));
}

function deny(reason: string): PolicyDecision {
  return { action: "deny", reason };
}

/** Workspace-relative path of `raw` under one of `roots`, or undefined if outside. */
export function relativeUnderRoots(
  raw: string,
  roots: readonly string[],
  home?: string,
): string | undefined {
  if (!roots.length) {
    return undefined;
  }
  const dirs = [...roots];
  // Lexical `..` and symlink escapes both count as outside.
  if (isPathOutsideWorkspace(raw, dirs, home)) {
    return undefined;
  }
  const rel = path.posix.normalize(normalizePolicyPath(raw, dirs, home).relative);
  if (rel === "." || rel === "") {
    return ".";
  }
  return rel.startsWith("../") || rel === ".." || path.posix.isAbsolute(rel) ? undefined : rel;
}

/** Can this seat write `raw` on its ticket? Returns a deny or null. */
export function checkSeatWrite(ctx: SeatPolicyContext, raw: string): PolicyDecision | null {
  const { charter, ticket } = ctx;
  if (charter.readonly) {
    return deny(`Seat role ${charter.role} is read-only`);
  }
  if (!ticket) {
    return deny(`Seat ${charter.name} has no ticket; writes need one`);
  }
  if (!ticket.scope.length) {
    return deny(`Ticket ${ticket.id} declares no scope paths`);
  }
  const rel = relativeUnderRoots(raw, ctx.roots, ctx.home);
  if (rel === undefined) {
    return deny(`"${raw}" is outside the ticket ${ticket.id} worktree`);
  }
  if (rel === ".") {
    return deny(`Writing the worktree root itself is not allowed`);
  }
  if (isSeatProtectedPath(rel)) {
    return deny(`"${rel}" is Knox / git control-plane state; only the CEO changes it`);
  }
  if (!ticket.scope.some((g) => pathMatchesGlob(rel, g))) {
    return deny(`"${rel}" is outside ticket ${ticket.id} scope; file a scope-change request`);
  }
  if (charter.writeScope && !charter.writeScope.some((g) => pathMatchesGlob(rel, g))) {
    return deny(`"${rel}" is outside the ${charter.role} write scope`);
  }
  const kind = classifyWrite(rel);
  if (!writeAllowedByAuthority(charter, kind, ticket.type)) {
    return deny(`Role ${charter.role} may not write ${kind} files on a ${ticket.type} ticket`);
  }
  return null;
}

// ---------------------------------------------------------------------------
// Per-call narrowing

function memoryAction(args: unknown): string | undefined {
  if (args && typeof args === "object" && "action" in args) {
    const action = (args as { action?: unknown }).action;
    return typeof action === "string" ? action : undefined;
  }
  if (typeof args === "string") {
    try {
      return memoryAction(JSON.parse(args));
    } catch {
      return undefined;
    }
  }
  return undefined;
}

/**
 * Decide one tool call for a seat. `null` = no objection (the session's own
 * decision stands). Never returns `allow`.
 */
export function evaluateSeatToolCall(
  ctx: SeatPolicyContext,
  input: Parameters<ToolPolicyNarrowing>[0],
): PolicyDecision | null {
  const { charter } = ctx;
  const { toolName, args, targets } = input;
  if (SEAT_BLOCKED_TOOLS.has(toolName)) {
    return deny(`Seats cannot call ${toolName}; file a ticket or a decision request instead`);
  }
  if (charter.tools && !charter.tools.includes(toolName)) {
    return deny(`Tool ${toolName} is not in the ${charter.name} charter`);
  }
  if (toolName === BuiltInToolNames.Memory) {
    const action = memoryAction(args);
    if (action && MEMORY_READ_ACTIONS.has(action)) {
      return null;
    }
    return charterCan(charter, "memory.write")
      ? null
      : deny(`Role ${charter.role} may recall memory but not change it`);
  }
  if (LANDING_TOOLS.has(toolName) && !charterCan(charter, "land") && !charterCan(charter, "revert")) {
    return deny(`Only Release or SRE seats may use ${toolName}`);
  }
  if (isMutatingPathTool(toolName)) {
    if (!targets.paths.length) {
      return deny(`${toolName} without a path cannot be scope-checked`);
    }
    for (const p of targets.paths) {
      const verdict = checkSeatWrite(ctx, p);
      if (verdict) {
        return verdict;
      }
    }
    return null;
  }
  if (COMMAND_TOOLS.has(toolName)) {
    if (charter.readonly) {
      return deny(`Seat role ${charter.role} is read-only and cannot run commands`);
    }
    if (targets.cwd && relativeUnderRoots(targets.cwd, ctx.roots, ctx.home) === undefined) {
      return deny(`Command cwd "${targets.cwd}" is outside the ticket worktree`);
    }
    if (targets.command) {
      for (const target of extractWriteTargets(targets.command)) {
        if (/^\/(?:tmp|var\/tmp)\//.test(target) || target === "/dev/null") {
          continue;
        }
        const verdict = checkSeatWrite(ctx, target);
        if (verdict) {
          return { action: "deny", reason: `Shell write: ${verdict.reason}` };
        }
      }
    }
    return null;
  }
  if (charter.readonly && !KNOWN_READONLY_TOOLS.has(toolName) && !ctx.readonlyTools?.has(toolName)) {
    // Unknown or non-readonly tool on a read-only seat: the catalog already
    // hid it; a call by name is denied rather than trusted.
    return deny(`Seat role ${charter.role} is read-only`);
  }
  return null;
}

const KNOWN_READONLY_TOOLS: ReadonlySet<string> = new Set<string>([
  BuiltInToolNames.ReadFile,
  BuiltInToolNames.Glob,
  BuiltInToolNames.ExactSearch,
  BuiltInToolNames.ViewSubdirectory,
  BuiltInToolNames.Lsp,
  BuiltInToolNames.EnhancedSearch,
]);

/** Readonly tool names of a catalog, for `SeatPolicyContext.readonlyTools`. */
export function readonlyToolNames(catalog: readonly Tool[]): ReadonlySet<string> {
  return new Set(catalog.filter((t) => t.readonly).map((t) => t.function.name));
}

/** The layer `evaluateToolPolicy({ narrowing })` takes for this seat. */
export function seatPolicyNarrowing(ctx: SeatPolicyContext): ToolPolicyNarrowing {
  return (input) => evaluateSeatToolCall(ctx, input);
}

// ---------------------------------------------------------------------------
// Org actions

export class OrgPolicyError extends Error {
  constructor(
    readonly action: OrgAction,
    readonly seat: string,
    message: string,
  ) {
    super(message);
    this.name = "OrgPolicyError";
  }
}

/** Throw unless the seat's charter carries `action`. */
export function assertOrgAction(seat: string, charter: Charter, action: OrgAction): void {
  if (!charterCan(charter, action)) {
    throw new OrgPolicyError(
      action,
      seat,
      `Seat ${seat} (${charter.role}) is not allowed to ${action}`,
    );
  }
}
