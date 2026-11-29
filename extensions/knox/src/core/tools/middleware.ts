/**
 * Enterprise-Grade Tool Call Middleware
 *
 * Provides a composable middleware pipeline for tool calls with:
 * - Input validation and sanitization
 * - Retry with exponential backoff and jitter
 * - Timeout enforcement
 * - Circuit breaker pattern
 * - Structured logging
 * - Argument repair for malformed JSON
 * - Concurrency control (file write locking)
 * - Performance monitoring
 *
 * Post-edit diagnostic verification and undo snapshots are NOT in this
 * middleware: they need the VS Code host. Core `tools/call` invokes optional
 * `IDE.runPostEditVerification` / `captureMutatingToolBefore` /
 * `recordMutatingToolAfter` so GUI chat and agent mode share one path.
 */

import { ContextItem, Tool, ToolExtras } from "..";
import { redactContextItems } from "../util/redactSecrets";
import {
  ToolCallError,
  ToolCallErrorCode,
  isToolInputError,
  toolFailureCategory,
} from "./errors";
import { coerceArgsToSchema, validateArgsAgainstSchema } from "./schemaArgs";
import { aliasPlanAction } from "./planDraft";
import {
  BuiltInToolNames,
  DEFAULT_VIEW_SUBDIRECTORY_MAX_FILES,
  resolveViewSubdirectoryMaxFiles,
} from "./builtIn";
import {
  assertToolPolicyAllowed,
  type AgentToolPolicy,
  type ToolPolicyNarrowing,
} from "./toolPolicy";
import { recentTurnWrites } from "./turnWrites";
import {
  parseBlockUntilMs,
  resolveAwaitTimeoutMs,
  TOOL_TIMEOUT_SLACK_MS,
} from "./shellJobs";
import {
  parseToolFilePath,
  TOOL_GLOB_ARG_KEYS,
  TOOL_PATH_ARG_KEYS,
} from "../util/toolFilePath";
import { extractPatchFilePaths } from "./applyPatchFormat";
import {
  asEditsArray,
  EDIT_NEW_KEYS,
  EDIT_OLD_KEYS,
  normalizeEditEntry,
} from "./editArgs";
import type { HookRunner } from "../hooks/hooks.js";
import { createKnoxLogger } from "../util/knoxLog";

// --- Retry Configuration -----------------------------------------------------

export interface RetryOptions {
  /** Maximum number of retry attempts (default: 3) */
  maxRetries: number;
  /** Base delay in ms for exponential backoff (default: 500) */
  baseDelayMs: number;
  /** Maximum delay cap in ms (default: 10000) */
  maxDelayMs: number;
  /** Backoff multiplier (default: 2) */
  multiplier: number;
  /** Add random jitter to prevent thundering herd (default: true) */
  jitter: boolean;
  /** Only retry errors matching these codes. If empty, retries all retryable errors */
  retryableCodes?: ToolCallErrorCode[];
}

const DEFAULT_RETRY: RetryOptions = {
  maxRetries: 3,
  baseDelayMs: 500,
  maxDelayMs: 10_000,
  multiplier: 2,
  jitter: true,
};

// --- Timeout Configuration ---------------------------------------------------

export interface TimeoutOptions {
  /** Timeout in milliseconds (default: 30000) */
  timeoutMs: number;
}

const DEFAULT_TIMEOUT: TimeoutOptions = {
  timeoutMs: 30_000,
};

// --- Circuit Breaker ---------------------------------------------------------

export interface CircuitBreakerOptions {
  /** Number of consecutive failures before opening circuit (default: 5) */
  failureThreshold: number;
  /** Time in ms before attempting to half-open the circuit (default: 60000) */
  resetTimeoutMs: number;
  /** Number of successes in half-open to close circuit (default: 2) */
  halfOpenSuccessThreshold: number;
}

const DEFAULT_CIRCUIT_BREAKER: CircuitBreakerOptions = {
  failureThreshold: 5,
  resetTimeoutMs: 60_000,
  halfOpenSuccessThreshold: 2,
};

type CircuitState = "closed" | "open" | "half-open";

interface CircuitBreakerState {
  state: CircuitState;
  consecutiveFailures: number;
  lastFailureTime: number;
  halfOpenSuccesses: number;
}

// --- Middleware Options ------------------------------------------------------

export interface ToolCallMiddlewareOptions {
  retry?: Partial<RetryOptions> | false;
  timeout?: Partial<TimeoutOptions> | false;
  circuitBreaker?: Partial<CircuitBreakerOptions> | false;
  validateArgs?: boolean;
  repairArgs?: boolean;
  logging?: boolean;
  /** User + project policy. The command guard still applies when omitted. */
  agentPolicy?: AgentToolPolicy | null;
  workspaceDirs?: string[];
  /** Settings default for `builtin_view_subdirectory` when the model omits maxFiles. */
  defaultMaxFiles?: number;
  /** K-023: PreToolUse / PostToolUse hooks. */
  hooks?: HookRunner | null;
  /**
   * ORG-020: a Department seat's charter / ticket-scope layer. Stricter only:
   * its deny applies, its allow is ignored (`evaluateToolPolicy`).
   */
  policyNarrowing?: ToolPolicyNarrowing | null;
}

const DEFAULT_OPTIONS: Required<ToolCallMiddlewareOptions> = {
  retry: DEFAULT_RETRY,
  timeout: DEFAULT_TIMEOUT,
  circuitBreaker: DEFAULT_CIRCUIT_BREAKER,
  validateArgs: true,
  repairArgs: true,
  logging: true,
  agentPolicy: null,
  workspaceDirs: [],
  defaultMaxFiles: DEFAULT_VIEW_SUBDIRECTORY_MAX_FILES,
  hooks: null,
  policyNarrowing: null,
};

// --- File Write Lock ---------------------------------------------------------

const fileWriteLocks = new Map<string, Promise<void>>();

/**
 * Acquire a write lock for a file path (prevents concurrent writes)
 */
export function canonicalizeWriteLockPath(filePath: string): string {
  let s = filePath.trim().replace(/\\/g, "/");
  try {
    s = decodeURIComponent(s);
  } catch {
    // keep the raw path
  }
  if (/^file:\/\//i.test(s)) {
    s = s.replace(/^file:\/\/\/([A-Za-z]:)/, "$1").replace(/^file:\/\//i, "");
  }
  s = s.replace(/\/+/g, "/").replace(/\/+$/, "");
  return s.toLowerCase();
}

async function acquireWriteLock(filePath: string): Promise<() => void> {
  const key = canonicalizeWriteLockPath(filePath);
  // Wait for any existing write to complete
  while (fileWriteLocks.has(key)) {
    await fileWriteLocks.get(key);
  }

  let releaseLock: () => void;
  const lockPromise = new Promise<void>((resolve) => {
    releaseLock = resolve;
  });

  fileWriteLocks.set(key, lockPromise);

  return () => {
    fileWriteLocks.delete(key);
    releaseLock!();
  };
}

/** Acquire locks in sorted order so multi-file patches cannot deadlock. */
async function acquireWriteLocks(paths: string[]): Promise<() => void> {
  const unique = [
    ...new Set(
      paths
        .filter((p) => typeof p === "string" && p.trim())
        .map(canonicalizeWriteLockPath),
    ),
  ].sort();
  const releases: Array<() => void> = [];
  for (const path of unique) {
    releases.push(await acquireWriteLock(path));
  }
  return () => {
    for (let i = releases.length - 1; i >= 0; i--) {
      releases[i]();
    }
  };
}

function collectWriteLockPaths(
  toolName: string,
  args: Record<string, any>,
): string[] {
  if (toolName === BuiltInToolNames.ApplyPatch) {
    const patch =
      typeof args.patch === "string"
        ? args.patch
        : typeof args.diff === "string"
          ? args.diff
          : "";
    return extractPatchFilePaths(patch);
  }
  if (typeof args.filepath === "string" && args.filepath.trim()) {
    return [args.filepath];
  }
  return [];
}

// --- Performance Metrics -----------------------------------------------------

interface ToolMetrics {
  totalCalls: number;
  successCount: number;
  failureCount: number;
  retryCount: number;
  avgDurationMs: number;
  lastCallTime: number;
  circuitBreakerTrips: number;
}

const metricsStore = new Map<string, ToolMetrics>();

function getOrCreateMetrics(toolName: string): ToolMetrics {
  let metrics = metricsStore.get(toolName);
  if (!metrics) {
    metrics = {
      totalCalls: 0,
      successCount: 0,
      failureCount: 0,
      retryCount: 0,
      avgDurationMs: 0,
      lastCallTime: 0,
      circuitBreakerTrips: 0,
    };
    metricsStore.set(toolName, metrics);
  }
  return metrics;
}

/**
 * Get metrics for a specific tool or all tools
 */
export function getToolMetrics(
  toolName?: string,
): ToolMetrics | Map<string, ToolMetrics> {
  if (toolName) {
    return getOrCreateMetrics(toolName);
  }
  return new Map(metricsStore);
}

/**
 * Reset all metrics
 */
export function resetToolMetrics(): void {
  metricsStore.clear();
}

// --- Circuit Breaker Store ---------------------------------------------------

const circuitBreakers = new Map<string, CircuitBreakerState>();

function getOrCreateCircuitBreaker(
  toolName: string,
): CircuitBreakerState {
  let cb = circuitBreakers.get(toolName);
  if (!cb) {
    cb = {
      state: "closed",
      consecutiveFailures: 0,
      lastFailureTime: 0,
      halfOpenSuccesses: 0,
    };
    circuitBreakers.set(toolName, cb);
  }
  return cb;
}

/**
 * Reset circuit breaker for a tool
 */
export function resetCircuitBreaker(toolName: string): void {
  circuitBreakers.delete(toolName);
}

/**
 * Reset all circuit breakers
 */
export function resetAllCircuitBreakers(): void {
  circuitBreakers.clear();
}

// --- JSON Repair -------------------------------------------------------------

/**
 * Attempt to repair malformed JSON argument strings.
 * Handles common LLM output issues:
 * - Trailing commas
 * - Single quotes instead of double quotes
 * - Unquoted keys
 * - Missing closing braces
 * - Escaped newlines in strings
 * - Control characters
 */
/**
 * Close open strings/objects/arrays so truncated tool arguments still parse.
 * Same idea as the GUI `incrementalParseJson` closer.
 */
function closePartialJson(raw: string): string {
  let inString = false;
  let escaped = false;
  const stack: string[] = [];
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (inString) {
      if (escaped) {
        escaped = false;
        continue;
      }
      if (ch === "\\") {
        escaped = true;
        continue;
      }
      if (ch === '"') {
        inString = false;
      }
      continue;
    }
    if (ch === '"') {
      inString = true;
      continue;
    }
    if (ch === "{") {
      stack.push("}");
    } else if (ch === "[") {
      stack.push("]");
    } else if ((ch === "}" || ch === "]") && stack.length) {
      stack.pop();
    }
  }
  let result = raw;
  if (escaped) {
    result = result.slice(0, -1);
  }
  if (inString) {
    result += '"';
  }
  result = result.replace(/\s+$/, "");
  result = result.replace(/,\s*$/, "");
  if (/:\s*$/.test(result)) {
    result = result.replace(/,?\s*"(?:[^"\\]|\\.)*"\s*:\s*$/, "");
  } else if (/([{,])\s*"(?:[^"\\]|\\.)*"?\s*$/.test(result)) {
    result = result.replace(/([{,])\s*"(?:[^"\\]|\\.)*"?\s*$/, (_, sep: string) =>
      sep === "{" ? "{" : "",
    );
  }
  result = result.replace(/,\s*$/, "");
  if (/[-.eE]$/.test(result)) {
    result += "0";
  }
  for (let i = stack.length - 1; i >= 0; i--) {
    result += stack[i];
  }
  return result;
}

/**
 * Models often put raw newlines and unescaped quotes inside JSON string
 * values (`"did the agent…"` in markdown). Escape those so JSON.parse works.
 */
function sanitizeJsonStringLiterals(raw: string): string {
  let out = "";
  let inString = false;
  let escaped = false;
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i];
    if (!inString) {
      out += ch;
      if (ch === '"') {
        inString = true;
      }
      continue;
    }
    if (escaped) {
      out += ch;
      escaped = false;
      continue;
    }
    if (ch === "\\") {
      out += ch;
      escaped = true;
      continue;
    }
    if (ch === "\n") {
      out += "\\n";
      continue;
    }
    if (ch === "\r") {
      out += "\\r";
      continue;
    }
    if (ch === "\t") {
      out += "\\t";
      continue;
    }
    if (ch === '"') {
      let j = i + 1;
      while (j < raw.length && /\s/.test(raw[j])) {
        j++;
      }
      const next = raw[j];
      const endsValue =
        next === undefined || next === "," || next === "}" || next === "]" || next === ":";
      if (endsValue) {
        inString = false;
        out += ch;
      } else {
        out += '\\"';
      }
      continue;
    }
    out += ch;
  }
  return out;
}

function tryParseJsonObject(raw: string): Record<string, any> | undefined {
  try {
    const result = JSON.parse(raw);
    if (result && typeof result === "object" && !Array.isArray(result)) {
      return result;
    }
  } catch {
    try {
      const result = JSON.parse(closePartialJson(raw));
      if (result && typeof result === "object" && !Array.isArray(result)) {
        return result;
      }
    } catch {
      // keep going
    }
  }
  return undefined;
}

export function repairJsonArgs(raw: string): Record<string, any> {
  if (!raw || typeof raw !== "string") {
    return {};
  }

  let str = raw.trim();

  // Strip markdown code fences if present
  if (str.startsWith("```")) {
    str = str.replace(/^```(?:json)?\s*\n?/, "").replace(/\n?```\s*$/, "");
  }

  const direct = tryParseJsonObject(str);
  if (direct) {
    return direct;
  }

  const sanitized = tryParseJsonObject(sanitizeJsonStringLiterals(str));
  if (sanitized) {
    return sanitized;
  }

  // Repair pass 1: handle common issues
  let repaired = str;

  // Remove control characters (except \n \r \t)
  repaired = repaired.replace(/[\x00-\x08\x0B\x0C\x0E-\x1F]/g, "");

  // Replace single quotes with double quotes (carefully)
  repaired = repaired.replace(
    /(?<=[\[{,:\s])'/g,
    '"',
  ).replace(
    /'(?=[,}\]:\s])/g,
    '"',
  );

  // Remove trailing commas
  repaired = repaired.replace(/,\s*([\]}])/g, "$1");

  // Ensure keys are quoted
  repaired = repaired.replace(
    /(?<=[{,]\s*)([a-zA-Z_$][\w$]*)\s*:/g,
    '"$1":',
  );

  // Fix missing closing brace
  const openBraces =
    (repaired.match(/{/g) || []).length -
    (repaired.match(/}/g) || []).length;
  if (openBraces > 0) {
    repaired += "}".repeat(openBraces);
  }

  // Fix missing closing bracket
  const openBrackets =
    (repaired.match(/\[/g) || []).length -
    (repaired.match(/]/g) || []).length;
  if (openBrackets > 0) {
    repaired += "]".repeat(openBrackets);
  }

  const afterPass1 =
    tryParseJsonObject(repaired) ?? tryParseJsonObject(sanitizeJsonStringLiterals(repaired));
  if (afterPass1) {
    return afterPass1;
  }

  // Repair pass 2: extract key-value pairs with regex
  return extractArgsFromString(sanitizeJsonStringLiterals(str));
}

/**
 * Last-resort argument extraction from malformed strings.
 * Extracts key-value pairs using pattern matching.
 */
function extractArgsFromString(str: string): Record<string, any> {
  const result: Record<string, any> = {};

  // Match "key": "value" patterns
  const stringPattern = /"(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)"/g;
  let match;
  while ((match = stringPattern.exec(str)) !== null) {
    result[match[1]] = match[2].replace(/\\"/g, '"').replace(/\\\\/g, "\\");
  }

  // Match "key": number patterns
  const numberPattern = /"(\w+)"\s*:\s*(-?\d+(?:\.\d+)?)/g;
  while ((match = numberPattern.exec(str)) !== null) {
    if (!(match[1] in result)) {
      result[match[1]] = parseFloat(match[2]);
    }
  }

  // Match "key": true/false patterns
  const boolPattern = /"(\w+)"\s*:\s*(true|false)/gi;
  while ((match = boolPattern.exec(str)) !== null) {
    if (!(match[1] in result)) {
      result[match[1]] = match[2].toLowerCase() === "true";
    }
  }

  return result;
}

// --- Argument Validation -----------------------------------------------------

/**
 * Fallback required params when a Tool has no JSON Schema `required` array.
 * Prefer schema-driven validation via {@link getRequiredToolParams}.
 */
const TOOL_REQUIRED_PARAMS: Record<string, string[]> = {
  [BuiltInToolNames.ReadFile]: ["filepath"],
  [BuiltInToolNames.CreateNewFile]: ["filepath", "contents"],
  [BuiltInToolNames.DeleteFile]: ["filepath"],
  [BuiltInToolNames.ExactSearch]: ["query"],
  [BuiltInToolNames.RunTerminalCommand]: ["command"],
  [BuiltInToolNames.ViewSubdirectory]: ["directory_path"],
  [BuiltInToolNames.SearchWeb]: ["query"],
  [BuiltInToolNames.FetchUrl]: ["url"],
  [BuiltInToolNames.EnhancedSearch]: ["query"],
  [BuiltInToolNames.IntelligentChain]: ["description"],
  [BuiltInToolNames.Skill]: ["name"],
  [BuiltInToolNames.Lsp]: ["operation"],
  [BuiltInToolNames.Memory]: ["action"],
  [BuiltInToolNames.GenerateTests]: ["filepath"],
  [BuiltInToolNames.AskUser]: ["questions"],
  [BuiltInToolNames.GitCommit]: ["message"],
  [BuiltInToolNames.GitBlame]: ["filepath"],
  [BuiltInToolNames.GitBisect]: ["action"],
  [BuiltInToolNames.PtyStart]: ["command"],
  [BuiltInToolNames.PtySend]: ["job_id"],
  [BuiltInToolNames.PtyRead]: ["job_id"],
  [BuiltInToolNames.Qemu]: ["action"],
  [BuiltInToolNames.Debug]: ["op"],
  [BuiltInToolNames.Kconfig]: ["op"],
};

/** Empty / null / undefined counts as missing (fail closed — no TODO placeholders). */
export function isMissingToolArg(value: unknown): boolean {
  if (value === undefined || value === null) {
    return true;
  }
  if (typeof value === "string" && value.trim() === "") {
    return true;
  }
  return false;
}

/**
 * Resolve required parameter names: Tool JSON Schema `required` first,
 * then the builtin fallback map. Empty = no validation for that tool.
 */
export function getRequiredToolParams(
  toolName: string,
  tool?: Tool,
): string[] {
  const fromSchema = tool?.function?.parameters?.required;
  if (Array.isArray(fromSchema) && fromSchema.length > 0) {
    return fromSchema.filter((p): p is string => typeof p === "string");
  }
  return TOOL_REQUIRED_PARAMS[toolName] ?? [];
}

/**
 * Validate tool arguments against schema / known required params.
 * Rejects missing or blank required strings — never fills placeholders.
 */
export function validateToolArgs(
  toolName: string,
  args: Record<string, any>,
  tool?: Tool,
): void {
  const required = getRequiredToolParams(toolName, tool);
  if (required.length === 0) {
    return;
  }

  const missing = required.filter((param) => isMissingToolArg(args[param]));
  if (missing.length === 0) {
    return;
  }

  const received = Object.keys(args);
  const bigContentHint =
    missing.includes("contents") &&
    (toolName === BuiltInToolNames.WriteFile ||
      toolName === BuiltInToolNames.CreateNewFile)
      ? ` The file body must be passed in the "contents" parameter. If the file is large, ` +
        `the call may have been cut off: create a small skeleton first, then add sections with builtin_edit_file.`
      : "";

  throw new ToolCallError({
    code: ToolCallErrorCode.MISSING_REQUIRED_PARAM,
    message:
      `Incomplete tool call for "${toolName}": missing required parameter(s) ` +
      `${missing.join(", ")} (received: ${received.join(", ") || "none"}). ` +
      `Re-issue the tool call with complete arguments; placeholders are not accepted.` +
      bigContentHint,
    toolName,
    retryable: false,
    context: {
      requiredParams: required,
      missingParams: missing,
      receivedParams: Object.keys(args),
    },
  });
}

/**
 * Tools whose implementation deliberately accepts looser input than the
 * schema (e.g. `ask_user` takes a bare question string, a JSON string, or an
 * object). They still get coercion, but not strict type rejection.
 */
const SCHEMA_TYPE_CHECK_EXEMPT = new Set<string>([
  BuiltInToolNames.AskUser,
  BuiltInToolNames.Plan,
]);

/**
 * Malformed JSON that was "repaired" and is now missing required parameters
 * almost always means the model's output was cut off mid-call (token limit),
 * e.g. a long `contents` emitted before `filepath`. Say so: a plain
 * "missing parameter" makes the model resend the same oversized call.
 */
export function truncatedArgsError(
  toolName: string,
  missing: ToolCallError,
): ToolCallError {
  const params = (missing.context?.missingParams as string[] | undefined) ?? [];
  const received = (missing.context?.receivedParams as string[] | undefined) ?? [];
  return new ToolCallError({
    code: ToolCallErrorCode.ARGUMENT_PARSE_ERROR,
    message:
      `The JSON arguments for "${toolName}" were cut off or malformed, so ${params.join(", ")} never arrived ` +
      `(only recovered: ${received.join(", ") || "nothing"}). The output limit was probably hit while writing a large body. ` +
      `Do NOT resend the same call. Split the work: write a short skeleton first (always put filepath before the body), ` +
      `then add sections with builtin_edit_file or builtin_apply_patch, keeping each call under roughly 200 lines.`,
    toolName,
    retryable: false,
    context: { category: "InvalidJson", truncated: true, missingParams: params, receivedParams: received },
  });
}

// --- Tool-Specific Timeout Overrides -----------------------------------------

const TOOL_TIMEOUT_OVERRIDES: Record<string, number> = {
  [BuiltInToolNames.RunTerminalCommand]: 120_000, // Self-backgrounds before this
  // action=test / action=gate wait like await-shell (cold cargo/go on Windows).
  [BuiltInToolNames.Build]: 600_000,
  [BuiltInToolNames.AwaitShell]: 600_000, // HL-14: 10 min per await slice
  [BuiltInToolNames.PtyStart]: 30_000,
  [BuiltInToolNames.PtySend]: 15_000,
  [BuiltInToolNames.PtyRead]: 30_000,
  [BuiltInToolNames.Qemu]: 30_000,
  [BuiltInToolNames.GitBisect]: 600_000,
  [BuiltInToolNames.SearchWeb]: 20_000,
  [BuiltInToolNames.FetchUrl]: 30_000,
  [BuiltInToolNames.Task]: 600_000, // HL-36: explore fan-out can run minutes
  [BuiltInToolNames.Debug]: 30_000,
};

// --- Write Operation Detection -----------------------------------------------

const WRITE_TOOLS = new Set([
  BuiltInToolNames.CreateNewFile,
  BuiltInToolNames.EditFile,
  BuiltInToolNames.WriteFile,
  BuiltInToolNames.DeleteFile,
  BuiltInToolNames.ApplyPatch,
  "composite_smart_edit",
  BuiltInToolNames.RunTerminalCommand,
  BuiltInToolNames.Build,
  BuiltInToolNames.PtyStart,
  BuiltInToolNames.PtySend,
  BuiltInToolNames.Qemu,
  BuiltInToolNames.Debug,
  BuiltInToolNames.GitBisect,
]);

function isWriteOperation(toolName: string): boolean {
  return WRITE_TOOLS.has(toolName as BuiltInToolNames);
}

// --- Logging -----------------------------------------------------------------

const toolCallLog = createKnoxLogger("ToolCall");

function logToolCall(
  level: "debug" | "info" | "warn" | "error",
  toolName: string,
  message: string,
  data?: Record<string, any>,
): void {
  const payload = data ? ` ${JSON.stringify(data)}` : "";
  toolCallLog[level](`${toolName}: ${message}${payload}`);
}

// --- Sleep with Jitter -------------------------------------------------------

function sleep(
  ms: number,
  abortSignal?: AbortSignal,
  toolName?: string,
): Promise<void> {
  if (abortSignal?.aborted) {
    throwIfAborted(abortSignal, toolName ?? "");
  }
  if (ms <= 0) {
    return Promise.resolve();
  }
  return new Promise((resolve, reject) => {
    const timeoutId = setTimeout(() => {
      abortSignal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timeoutId);
      reject(
        new ToolCallError({
          code: ToolCallErrorCode.CANCELLED,
          message: `Tool "${toolName ?? ""}" cancelled`,
          toolName: toolName ?? "",
          retryable: false,
        }),
      );
    };
    abortSignal?.addEventListener("abort", onAbort, { once: true });
  });
}

function calculateBackoff(
  attempt: number,
  opts: RetryOptions,
): number {
  const exponentialDelay =
    opts.baseDelayMs * Math.pow(opts.multiplier, attempt - 1);
  const capped = Math.min(exponentialDelay, opts.maxDelayMs);

  if (opts.jitter) {
    // Full jitter: uniform random between 0 and capped delay
    return Math.random() * capped;
  }
  return capped;
}

// --- Main Middleware ---------------------------------------------------------

/**
 * Enterprise-grade tool call middleware.
 *
 * Wraps the raw tool execution function with:
 * 1. Argument parsing & repair
 * 2. Input validation
 * 3. Circuit breaker check
 * 4. Timeout enforcement
 * 5. Retry with exponential backoff + jitter
 * 6. File write locking
 * 7. Structured error handling
 * 8. Performance metrics
 * 9. Structured logging
 */
export async function executeToolWithMiddleware(
  executeFn: (
    tool: Tool,
    args: Record<string, any>,
    extras: ToolExtras,
  ) => Promise<ContextItem[]>,
  tool: Tool,
  rawArgs: any,
  extras: ToolExtras,
  options?: Partial<ToolCallMiddlewareOptions>,
): Promise<ContextItem[]> {
  const opts = mergeOptions(options);
  const toolName = tool.uri ?? tool.function.name;
  const metrics = getOrCreateMetrics(toolName);
  const startTime = Date.now();

  metrics.totalCalls++;
  metrics.lastCallTime = startTime;

  if (opts.logging) {
    logToolCall("debug", toolName, "Starting tool call", {
      hasArgs: rawArgs !== undefined && rawArgs !== null,
    });
  }

  // -- Step 1: Parse & Repair Arguments ----------------------------------
  let args: Record<string, any>;
  let argsRepaired = false;
  try {
    const parsedArgs = parseAndRepairArgs(rawArgs, toolName, opts.repairArgs as boolean);
    argsRepaired = wasArgsRepaired(parsedArgs);
    args = normalizeToolArgs(
      toolName,
      parsedArgs,
      { defaultMaxFiles: opts.defaultMaxFiles },
    );
    // Repair unambiguous type slips ("50" → 50, "true" → true, JSON string →
    // array, null optional → omitted) before anything inspects the values.
    args = coerceArgsToSchema(args, tool.function?.parameters);
  } catch (error) {
    metrics.failureCount++;
    throw ToolCallError.from(error, toolName, {
      code: ToolCallErrorCode.ARGUMENT_PARSE_ERROR,
    });
  }

  // -- Step 1b: PreToolUse hooks (may deny or rewrite args) --------------
  if (opts.hooks?.has("PreToolUse")) {
    const pre = await opts.hooks.run("PreToolUse", { toolName, args });
    if (pre.denied) {
      metrics.failureCount++;
      throw new ToolCallError({
        code: ToolCallErrorCode.PERMISSION_DENIED,
        message:
          `Denied by a PreToolUse hook before "${toolName}" ran (the tool itself was not executed). ` +
          `Hook command: \`${pre.denied.command}\`. ` +
          (pre.denied.reason === "Blocked by hook"
            ? "The hook gave no reason (it exited 2 without writing to stderr). Edit or remove it in .knoxcoder/hooks.json or the config.yaml `hooks:` block."
            : `Reason: ${pre.denied.reason}`),
        toolName,
        retryable: false,
      });
    }
    if (pre.args) {
      args = pre.args as Record<string, any>;
    }
  }

  // -- Step 2: Validate Arguments ----------------------------------------
  if (opts.validateArgs) {
    try {
      validateToolArgs(toolName, args, tool);
      if (!SCHEMA_TYPE_CHECK_EXEMPT.has(toolName)) {
        validateArgsAgainstSchema(toolName, args, tool.function?.parameters);
      }
    } catch (error) {
      metrics.failureCount++;
      if (
        argsRepaired &&
        error instanceof ToolCallError &&
        error.code === ToolCallErrorCode.MISSING_REQUIRED_PARAM
      ) {
        throw truncatedArgsError(toolName, error);
      }
      throw error instanceof ToolCallError
        ? error
        : ToolCallError.from(error, toolName);
    }
  }

  // -- Step 2b: Path / command policy (deny is hard; ask is GUI-only) --
  try {
    const workspaceDirs =
      options?.workspaceDirs ??
      (await (extras?.fs ?? extras?.ide)
        ?.getWorkspaceDirs()
        .catch(() => []) ?? []);
    assertToolPolicyAllowed({
      toolName,
      args,
      policy: options?.agentPolicy,
      workspaceDirs,
      recentWrites: recentTurnWrites(extras.soul?.sessionId),
      narrowing: opts.policyNarrowing,
    });
  } catch (error) {
    metrics.failureCount++;
    throw error instanceof ToolCallError
      ? error
      : ToolCallError.from(error, toolName, {
          code: ToolCallErrorCode.PERMISSION_DENIED,
        });
  }

  // -- Step 3: Circuit Breaker -------------------------------------------
  if (opts.circuitBreaker !== false) {
    const cbOpts = {
      ...DEFAULT_CIRCUIT_BREAKER,
      ...(typeof opts.circuitBreaker === "object" ? opts.circuitBreaker : {}),
    };
    checkCircuitBreaker(toolName, cbOpts);
  }

  // -- Step 4: Acquire Write Lock (if applicable) ------------------------
  let releaseWriteLock: (() => void) | undefined;
  if (isWriteOperation(toolName)) {
    const lockPaths = collectWriteLockPaths(toolName, args);
    if (lockPaths.length > 0) {
      releaseWriteLock = await acquireWriteLocks(lockPaths);
    }
  }

  // -- Step 5: Execute With Retry + Timeout ------------------------------
  try {
    const retryOpts =
      opts.retry !== false
        ? { ...DEFAULT_RETRY, ...(typeof opts.retry === "object" ? opts.retry : {}) }
        : null;

    const timeoutMs = resolveToolTimeoutMs(toolName, opts.timeout, args);
    const abortSignal = extras.abortSignal;

    // Bail before side effects if the user already cancelled.
    throwIfAborted(abortSignal, toolName);

    const result = await executeWithRetry(
      () =>
        executeWithTimeout(
          () => executeFn(tool, args, extras),
          timeoutMs,
          toolName,
          abortSignal,
        ),
      retryOpts,
      toolName,
      metrics,
      opts.logging as boolean,
      1,
      abortSignal,
    );

    // -- Success -------------------------------------------------------
    metrics.successCount++;
    const duration = Date.now() - startTime;
    updateAvgDuration(metrics, duration);

    if (opts.circuitBreaker !== false) {
      recordCircuitBreakerSuccess(toolName, {
        ...DEFAULT_CIRCUIT_BREAKER,
        ...(typeof opts.circuitBreaker === "object" ? opts.circuitBreaker : {}),
      });
    }

    if (opts.logging) {
      logToolCall("debug", toolName, "Tool call succeeded", {
        durationMs: duration,
        outputItems: result.length,
      });
    }

    // K-006: secrets never reach the transcript, memory, checkpoints or logs.
    const redacted = redactContextItems(result);
    if (opts.hooks?.has("PostToolUse")) {
      const post = await opts.hooks.run("PostToolUse", {
        toolName,
        args,
        result: redacted.map((i) => i.content).join("\n").slice(0, 20_000),
      });
      if (post.additionalContext.length) {
        redacted.push({
          name: "PostToolUse hook",
          description: "Context added by a PostToolUse hook",
          content: post.additionalContext.join("\n"),
        });
      }
    }
    return redacted;
  } catch (error) {
    // -- Failure -----------------------------------------------------
    metrics.failureCount++;
    const duration = Date.now() - startTime;
    updateAvgDuration(metrics, duration);

    const toolError = ToolCallError.from(error, toolName);

    // Only environment/tool failures trip the breaker. A model sending a bad
    // path or a non-matching old_string is not a broken tool.
    if (opts.circuitBreaker !== false && !isToolInputError(toolError.code)) {
      const cbOpts = {
        ...DEFAULT_CIRCUIT_BREAKER,
        ...(typeof opts.circuitBreaker === "object" ? opts.circuitBreaker : {}),
      };
      recordCircuitBreakerFailure(toolName, cbOpts);
    }

    if (opts.logging) {
      logToolCall("error", toolName, "Tool call failed", {
        durationMs: duration,
        errorCode: toolError.code,
        category: toolFailureCategory(toolError),
        errorMessage: toolError.message,
        retryable: toolError.retryable,
      });
    }

    throw toolError;
  } finally {
    if (releaseWriteLock) {
      releaseWriteLock();
    }
  }
}

// --- Internal Helpers --------------------------------------------------------

function mergeOptions(
  partial?: Partial<ToolCallMiddlewareOptions>,
): Required<ToolCallMiddlewareOptions> {
  if (!partial) return DEFAULT_OPTIONS;

  return {
    retry:
      partial.retry === false
        ? false
        : partial.retry
          ? { ...DEFAULT_RETRY, ...partial.retry }
          : DEFAULT_OPTIONS.retry,
    timeout:
      partial.timeout === false
        ? false
        : partial.timeout
          ? { ...DEFAULT_TIMEOUT, ...partial.timeout }
          : DEFAULT_OPTIONS.timeout,
    circuitBreaker:
      partial.circuitBreaker === false
        ? false
        : partial.circuitBreaker
          ? { ...DEFAULT_CIRCUIT_BREAKER, ...partial.circuitBreaker }
          : DEFAULT_OPTIONS.circuitBreaker,
    validateArgs: partial.validateArgs ?? DEFAULT_OPTIONS.validateArgs,
    repairArgs: partial.repairArgs ?? DEFAULT_OPTIONS.repairArgs,
    logging: partial.logging ?? DEFAULT_OPTIONS.logging,
    agentPolicy: partial.agentPolicy ?? DEFAULT_OPTIONS.agentPolicy,
    workspaceDirs: partial.workspaceDirs ?? DEFAULT_OPTIONS.workspaceDirs,
    defaultMaxFiles:
      partial.defaultMaxFiles ?? DEFAULT_OPTIONS.defaultMaxFiles,
    hooks: partial.hooks ?? DEFAULT_OPTIONS.hooks,
    policyNarrowing: partial.policyNarrowing ?? DEFAULT_OPTIONS.policyNarrowing,
  };
}

/**
 * Map common LLM argument aliases onto the schema names the impls expect.
 * Does not invent values — only copies an existing alias when the canonical
 * key is missing.
 */
export function normalizeToolArgs(
  toolName: string,
  args: Record<string, any>,
  defaults?: { defaultMaxFiles?: number },
): Record<string, any> {
  const next = { ...args };

  const copyIfMissing = (canonical: string, aliases: string[]) => {
    if (!isMissingToolArg(next[canonical])) {
      return;
    }
    for (const alias of aliases) {
      if (!isMissingToolArg(next[alias])) {
        next[canonical] = next[alias];
        return;
      }
    }
  };

  switch (toolName) {
    case BuiltInToolNames.ReadFile:
    case BuiltInToolNames.CreateNewFile:
    case BuiltInToolNames.EditFile:
    case BuiltInToolNames.WriteFile:
    case BuiltInToolNames.DeleteFile:
    case BuiltInToolNames.GenerateTests:
      copyIfMissing("filepath", [
        "path",
        "file_path",
        "file",
        "filename",
        "target_file",
      ]);
      if (
        toolName === BuiltInToolNames.WriteFile ||
        toolName === BuiltInToolNames.CreateNewFile
      ) {
        copyIfMissing("contents", [
          "content",
          "file_content",
          "file_contents",
          "fileContent",
          "fileContents",
          "text",
          "body",
          "code",
        ]);
      }
      if (toolName === BuiltInToolNames.ReadFile) {
        copyIfMissing("startLine", [
          "start_line",
          "start",
          "from_line",
          "line",
        ]);
        copyIfMissing("endLine", ["end_line", "end", "to_line"]);
      }
      if (toolName === BuiltInToolNames.EditFile) {
        copyIfMissing("old_string", [...EDIT_OLD_KEYS.filter((k) => k !== "old_string")]);
        copyIfMissing("new_string", [...EDIT_NEW_KEYS.filter((k) => k !== "new_string")]);
        copyIfMissing("replace_all", ["replaceAll"]);
        const listed = asEditsArray(next.edits);
        if (listed) {
          next.edits = listed.map((entry) => normalizeEditEntry(entry));
        }
      }
      break;
    case BuiltInToolNames.ApplyPatch:
      copyIfMissing("patch", ["diff", "contents", "content", "text"]);
      if (Array.isArray(next.patch) && next.patch.every((line: unknown) => typeof line === "string")) {
        next.patch = next.patch.join("\n");
      }
      break;
    case BuiltInToolNames.ViewSubdirectory:
      copyIfMissing("directory_path", [
        "path",
        "directory",
        "dir",
        "directoryPath",
        "target_directory",
      ]);
      // Omitted/empty path means "the workspace root" rather than a hard failure.
      if (isMissingToolArg(next.directory_path)) {
        next.directory_path = ".";
      }
      if (isMissingToolArg(next.maxFiles)) {
        next.maxFiles = resolveViewSubdirectoryMaxFiles(defaults?.defaultMaxFiles);
      }
      break;
    case BuiltInToolNames.Glob:
      copyIfMissing("pattern", ["glob", "glob_pattern", "query"]);
      copyIfMissing("target_directory", [
        "directory_path",
        "directory",
        "path",
      ]);
      break;
    case BuiltInToolNames.ExactSearch:
      copyIfMissing("query", ["pattern", "search", "regex"]);
      copyIfMissing("path", ["directory", "dir", "target_directory", "cwd"]);
      copyIfMissing("fileGlob", ["glob", "include", "include_glob"]);
      copyIfMissing("excludeGlob", ["exclude", "exclude_glob"]);
      copyIfMissing("maxResults", ["head_limit", "limit", "max"]);
      copyIfMissing("outputMode", ["output_mode"]);
      break;
    case BuiltInToolNames.RunTerminalCommand:
      copyIfMissing("command", ["cmd", "shell"]);
      copyIfMissing("working_directory", ["cwd", "directory", "path"]);
      break;
    case BuiltInToolNames.PtyStart:
      copyIfMissing("command", ["cmd", "shell"]);
      copyIfMissing("working_directory", ["cwd", "directory", "path"]);
      break;
    case BuiltInToolNames.PtySend:
    case BuiltInToolNames.PtyRead:
    case BuiltInToolNames.AwaitShell:
      copyIfMissing("job_id", ["jobId", "id"]);
      copyIfMissing("timeout_ms", ["timeout", "block_until_ms"]);
      copyIfMissing("since_byte", ["sinceByte", "offset"]);
      copyIfMissing("tail_lines", ["tailLines", "tail"]);
      break;
    case BuiltInToolNames.SearchWeb:
      copyIfMissing("query", ["q", "search", "prompt"]);
      break;
    case BuiltInToolNames.FetchUrl:
      copyIfMissing("url", ["uri", "link", "href", "address"]);
      break;
    case BuiltInToolNames.Lsp:
      copyIfMissing("filePath", ["filepath", "file_path", "path", "file"]);
      break;
    case BuiltInToolNames.Plan:
      copyIfMissing("steps", ["items", "checklist", "plan_steps", "todos"]);
      copyIfMissing("title", ["name", "goal", "task", "summary"]);
      copyIfMissing("step_id", ["stepId"]);
      copyIfMissing("new_title", ["newTitle", "rename"]);
      if (typeof next.action === "string") {
        next.action = aliasPlanAction(next.action);
      }
      break;
    default:
      break;
  }

  sanitizeToolPathArgs(toolName, next);
  return next;
}

function sanitizeToolPathArgs(
  toolName: string,
  next: Record<string, any>,
): void {
  for (const key of Object.keys(next)) {
    if (typeof next[key] !== "string") {
      continue;
    }
    const isPath = TOOL_PATH_ARG_KEYS.has(key);
    const isGlob =
      TOOL_GLOB_ARG_KEYS.has(key) ||
      (toolName === BuiltInToolNames.Glob && key === "pattern");
    if (!isPath && !isGlob) {
      continue;
    }
    const parsed = parseToolFilePath(next[key]);
    next[key] = parsed.filepath;
    if (!parsed.startLine) {
      continue;
    }
    if (
      toolName === BuiltInToolNames.ReadFile &&
      (key === "filepath" ||
        key === "file_path" ||
        key === "file" ||
        key === "path" ||
        key === "target_file")
    ) {
      if (isMissingToolArg(next.startLine)) {
        next.startLine = parsed.startLine;
      }
      if (isMissingToolArg(next.endLine) && parsed.endLine) {
        next.endLine = parsed.endLine;
      }
    }
    if (
      toolName === BuiltInToolNames.Lsp &&
      (key === "filePath" || key === "filepath")
    ) {
      if (isMissingToolArg(next.line)) {
        next.line = parsed.startLine;
      }
    }
  }
}

/** Arguments objects that only exist because malformed JSON was repaired. */
const repairedArgObjects = new WeakSet<object>();

export function wasArgsRepaired(args: object): boolean {
  return repairedArgObjects.has(args);
}

function parseAndRepairArgs(
  rawArgs: any,
  toolName: string,
  repair: boolean,
): Record<string, any> {
  // Already an object
  if (typeof rawArgs === "object" && rawArgs !== null && !Array.isArray(rawArgs)) {
    return rawArgs;
  }

  // Undefined/null
  if (rawArgs === undefined || rawArgs === null) {
    return {};
  }

  // String - try to parse
  if (typeof rawArgs === "string") {
    try {
      const parsed = JSON.parse(rawArgs || "{}");
      return typeof parsed === "object" && parsed !== null ? parsed : {};
    } catch {
      if (repair) {
        const repaired = repairJsonArgs(rawArgs);
        if (Object.keys(repaired).length > 0) {
          logToolCall("warn", toolName, "Repaired malformed arguments", {
            originalLength: rawArgs.length,
            repairedKeys: Object.keys(repaired),
          });
          repairedArgObjects.add(repaired);
          return repaired;
        }
      }
      throw new ToolCallError({
        code: ToolCallErrorCode.ARGUMENT_PARSE_ERROR,
        message: `Failed to parse tool arguments: ${rawArgs.substring(0, 200)}`,
        toolName,
        retryable: false,
        context: { rawArgs: rawArgs.substring(0, 500) },
      });
    }
  }

  return {};
}

function requestedToolWaitMs(
  toolName: string,
  args: Record<string, unknown> | undefined,
): number | undefined {
  if (!args) {
    return undefined;
  }
  const raw = args.timeout_ms ?? args.timeout ?? args.block_until_ms;
  if (toolName === BuiltInToolNames.AwaitShell) {
    if (raw === undefined) {
      return resolveAwaitTimeoutMs();
    }
    return parseBlockUntilMs(raw);
  }
  if (toolName === BuiltInToolNames.PtyRead) {
    if (raw === undefined) {
      return 5_000;
    }
    return parseBlockUntilMs(raw);
  }
  if (toolName === BuiltInToolNames.Qemu) {
    if (raw === undefined) {
      return 5_000;
    }
    return parseBlockUntilMs(raw);
  }
  return undefined;
}

/**
 * Middleware timeout for a tool call. Long waits (`await_shell`, `pty_read`)
 * extend past the per-tool override so EXECUTION_TIMEOUT does not fire first.
 */
export function resolveToolTimeoutMs(
  toolName: string,
  timeoutConfig: Partial<TimeoutOptions> | false | undefined,
  args?: Record<string, unknown>,
): number {
  if (timeoutConfig === false) {
    return 0;
  }

  const override = TOOL_TIMEOUT_OVERRIDES[toolName];
  const base =
    override ??
    (typeof timeoutConfig === "object" ? timeoutConfig.timeoutMs : undefined) ??
    DEFAULT_TIMEOUT.timeoutMs;

  const requested = requestedToolWaitMs(toolName, args);
  if (requested === undefined || requested === 0) {
    return base;
  }
  return Math.max(base, requested + TOOL_TIMEOUT_SLACK_MS);
}

function throwIfAborted(abortSignal: AbortSignal | undefined, toolName: string): void {
  if (abortSignal?.aborted) {
    throw new ToolCallError({
      code: ToolCallErrorCode.CANCELLED,
      message: `Tool "${toolName}" cancelled`,
      toolName,
      retryable: false,
    });
  }
}

async function executeWithTimeout<T>(
  fn: () => Promise<T>,
  timeoutMs: number,
  toolName: string,
  abortSignal?: AbortSignal,
): Promise<T> {
  throwIfAborted(abortSignal, toolName);

  if (timeoutMs <= 0 && !abortSignal) {
    return fn();
  }

  let timeoutId: ReturnType<typeof setTimeout> | undefined;
  const races: Promise<T>[] = [fn()];

  if (timeoutMs > 0) {
    races.push(
      new Promise<never>((_, reject) => {
        timeoutId = setTimeout(() => {
          reject(
            new ToolCallError({
              code: ToolCallErrorCode.EXECUTION_TIMEOUT,
              message: `Tool "${toolName}" timed out after ${timeoutMs}ms`,
              toolName,
              // Mutating tools may have already written; retrying duplicates
              // the side effect (second write, second shell run).
              retryable: !isWriteOperation(toolName),
              context: { timeoutMs },
            }),
          );
        }, timeoutMs);
      }),
    );
  }

  let onAbort: (() => void) | undefined;
  if (abortSignal) {
    races.push(
      new Promise<never>((_, reject) => {
        onAbort = () => {
          reject(
            new ToolCallError({
              code: ToolCallErrorCode.CANCELLED,
              message: `Tool "${toolName}" cancelled`,
              toolName,
              retryable: false,
            }),
          );
        };
        abortSignal.addEventListener("abort", onAbort, { once: true });
      }),
    );
  }

  try {
    return await Promise.race(races);
  } finally {
    if (timeoutId !== undefined) {
      clearTimeout(timeoutId);
    }
    if (onAbort && abortSignal) {
      abortSignal.removeEventListener("abort", onAbort);
    }
  }
}

async function executeWithRetry<T>(
  fn: () => Promise<T>,
  retryOpts: RetryOptions | null,
  toolName: string,
  metrics: ToolMetrics,
  logging: boolean,
  attempt: number = 1,
  abortSignal?: AbortSignal,
): Promise<T> {
  throwIfAborted(abortSignal, toolName);

  try {
    return await fn();
  } catch (error) {
    if (!retryOpts || attempt > retryOpts.maxRetries) {
      throw error;
    }

    const toolError = ToolCallError.from(error, toolName);

    // Never retry cancellation, other non-retryable errors, or a timed-out
    // mutating tool (the first attempt may already have taken effect).
    if (
      !toolError.retryable ||
      toolError.code === ToolCallErrorCode.CANCELLED ||
      (toolError.code === ToolCallErrorCode.EXECUTION_TIMEOUT &&
        isWriteOperation(toolName))
    ) {
      throw toolError;
    }

    // Check if error code matches retryable codes filter
    if (
      retryOpts.retryableCodes &&
      retryOpts.retryableCodes.length > 0 &&
      !retryOpts.retryableCodes.includes(toolError.code)
    ) {
      throw toolError;
    }

    throwIfAborted(abortSignal, toolName);

    const delay = calculateBackoff(attempt, retryOpts);
    metrics.retryCount++;

    if (logging) {
      logToolCall("warn", toolName, `Retrying (attempt ${attempt}/${retryOpts.maxRetries})`, {
        errorCode: toolError.code,
        delayMs: Math.round(delay),
      });
    }

    await sleep(delay, abortSignal, toolName);

    return executeWithRetry(
      fn,
      retryOpts,
      toolName,
      metrics,
      logging,
      attempt + 1,
      abortSignal,
    );
  }
}

function checkCircuitBreaker(
  toolName: string,
  opts: CircuitBreakerOptions,
): void {
  const cb = getOrCreateCircuitBreaker(toolName);

  switch (cb.state) {
    case "open": {
      const timeSinceLastFailure = Date.now() - cb.lastFailureTime;
      if (timeSinceLastFailure >= opts.resetTimeoutMs) {
        // Transition to half-open
        cb.state = "half-open";
        cb.halfOpenSuccesses = 0;
        logToolCall("debug", toolName, "Circuit breaker transitioned to half-open");
      } else {
        throw new ToolCallError({
          code: ToolCallErrorCode.CIRCUIT_OPEN,
          message: `Circuit breaker is open for tool "${toolName}". Will retry in ${Math.round((opts.resetTimeoutMs - timeSinceLastFailure) / 1000)}s`,
          toolName,
          retryable: false,
          context: {
            consecutiveFailures: cb.consecutiveFailures,
            timeSinceLastFailure,
            resetTimeoutMs: opts.resetTimeoutMs,
          },
        });
      }
      break;
    }
    case "half-open":
      // Allow the call through — will be tracked by success/failure handlers
      break;
    case "closed":
      // Normal operation
      break;
  }
}

function recordCircuitBreakerSuccess(
  toolName: string,
  opts: CircuitBreakerOptions,
): void {
  const cb = getOrCreateCircuitBreaker(toolName);
  cb.consecutiveFailures = 0;

  if (cb.state === "half-open") {
    cb.halfOpenSuccesses++;
    if (cb.halfOpenSuccesses >= opts.halfOpenSuccessThreshold) {
      cb.state = "closed";
      logToolCall("debug", toolName, "Circuit breaker closed (recovered)");
    }
  }
}

function recordCircuitBreakerFailure(
  toolName: string,
  opts: CircuitBreakerOptions,
): void {
  const cb = getOrCreateCircuitBreaker(toolName);
  cb.consecutiveFailures++;
  cb.lastFailureTime = Date.now();

  if (cb.state === "half-open") {
    cb.state = "open";
    const metrics = getOrCreateMetrics(toolName);
    metrics.circuitBreakerTrips++;
    logToolCall("warn", toolName, "Circuit breaker re-opened from half-open");
    return;
  }

  if (
    cb.state === "closed" &&
    cb.consecutiveFailures >= opts.failureThreshold
  ) {
    cb.state = "open";
    const metrics = getOrCreateMetrics(toolName);
    metrics.circuitBreakerTrips++;
    logToolCall(
      "warn",
      toolName,
      `Circuit breaker opened after ${cb.consecutiveFailures} consecutive failures`,
    );
  }
}

function updateAvgDuration(metrics: ToolMetrics, duration: number): void {
  if (metrics.totalCalls <= 1) {
    metrics.avgDurationMs = duration;
  } else {
    // Exponential moving average
    const alpha = 0.2;
    metrics.avgDurationMs =
      alpha * duration + (1 - alpha) * metrics.avgDurationMs;
  }
}
