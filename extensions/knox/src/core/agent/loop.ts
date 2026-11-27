/**
 * Shared Agent tool loop (HL-01).
 *
 * Eval, subagents, and `/autonomous` call this instead of each reimplementing
 * stream → parse tools → execute → append → repeat. GUI Agent chat stays the
 * product UI (permission prompts on Agent chat and `/autonomous`) and uses the
 * same readonly-batch, doom-loop, and auto-approve rules via `toolBatch.ts`,
 * `doomLoop.ts`, and `permissions.ts`. GUI Agent chat also calls this runtime
 * with stream/permission adapters (`onChunk`, `approveTool`).
 */

import type {
  AssistantChatMessage,
  ChatMessage,
  ContextItem,
  PromptLog,
  Tool,
  ToolCallDelta,
  ToolExtras,
} from "..";
import {
  compactMessagesAsync,
  DEFAULT_COMPACTION_CONFIG,
  LLM_COMPACT_TOOL_THRESHOLD,
} from "../compaction/index";
import { totalMessageTokens } from "../compaction/tokenBudget";
import { DEFAULT_DOOM_LOOP_THRESHOLD } from "../config/agentProfile";
import { detectDoomLoopWithJev } from "../jev/doomSemantic";
import { countFunctionTokens } from "../llm/countTokens";
import { hydrateAssistantTextToolCalls } from "../llm/parseTextToolCalls";
import {
  diagnosticSignature,
  parseBuildOutput,
} from "../tools/build/parseDiagnostics";
import { resolveBuiltInToolCall } from "../tools/builtIn";
import {
  getRequiredToolParams,
  isMissingToolArg,
  repairJsonArgs,
  truncatedArgsError,
} from "../tools/middleware";
import {
  ToolCallError,
  ToolCallErrorCode,
  formatToolErrorForModel,
} from "../tools/errors";
import { renderChatMessage, renderContextItems } from "../util/messageContent";

import {
  buildDoomLoopBlockedMessage,
  buildDoomLoopSummaryInstruction,
  detectDoomLoop,
  type DoomLoopCall,
  type DoomLoopHit,
} from "./doomLoop";
import {
  COMPACT_TRIGGER_RATIO,
  calibrationRatio,
  countRoutedTokensWithMargin,
  resolveContextWindow,
} from "./contextBudget";
import { fitWindowForCall } from "../context/memory/brain/TaskRouter.js";
import { resolveMemoryWindow } from "../context/memory/brain/window.js";
import {
  getTurnScope,
  runWithTurnScopeAsync,
} from "../context/turnScope.js";
import type { PermissionMode } from "./permissions";
import {
  computeRetryDelayMs,
  isTransientStreamError,
  resolveStreamRetry,
  type StreamRetryEvent,
  type StreamRetryOptions,
} from "./streamRetry";
import { canRunToolInParallel } from "./toolBatch";
import {
  buildPlanHoldInstruction,
  countPlanRemaining,
  PLAN_HOLD_MARKER,
  resolveOpenPlan,
} from "../tools/planStore";

export type AgentLoopStoppedReason =
  | "completed"
  | "max_steps"
  | "aborted"
  | "error"
  | "doom_loop";

export type AgentLoopHold =
  | { kind: "oracle"; errors: number }
  | { kind: "plan"; remaining: number };

/** Injected when a no-tool reply is held because the last oracle is still red. */
export const ORACLE_HOLD_MARKER = "Oracle still red";

/**
 * Extra no-tool rounds while the oracle stays red. Unlimited `maxSteps` would
 * otherwise loop forever on a permanently red tree.
 */
export const MAX_ORACLE_HOLD_ROUNDS = 8;

/**
 * Consecutive no-tool oracle-holds with the same diagnostic signature
 * (K-062). Changing gcc/test errors still use `MAX_ORACLE_HOLD_ROUNDS`.
 */
export const ORACLE_HOLD_STUCK_THRESHOLD = 3;

/**
 * Extra no-tool rounds while a task plan is still open. Unlimited `maxSteps`
 * would otherwise loop forever when the model keeps printing junk (for
 * example leaked `<budget:token_budget>`) instead of calling builtin_plan.
 */
export const MAX_PLAN_HOLD_ROUNDS = 8;

/**
 * Consecutive no-tool plan-holds with the same assistant text. A model that
 * echoes the same leak every round must not sit on the plan-hold path.
 */
export const PLAN_HOLD_STUCK_THRESHOLD = 3;

export interface AgentLoopToolCall {
  id?: string;
  name: string;
  args: Record<string, unknown>;
  rawArguments?: string;
  /** Set when the model's arguments were not valid JSON and could not be repaired. */
  argsError?: ToolCallError;
}

export interface AgentLoopToolResult {
  name: string;
  args: Record<string, unknown>;
  output: ContextItem[];
  ok: boolean;
  error?: string;
}

export interface AgentLoopStep {
  assistant: AssistantChatMessage;
  toolCalls: AgentLoopToolCall[];
  results: AgentLoopToolResult[];
}

export interface AgentLoopResult {
  stoppedReason: AgentLoopStoppedReason;
  steps: number;
  summary: string;
  messages: ChatMessage[];
}

export interface AgentLoopOptions {
  extras: Pick<ToolExtras, "llm" | "abortSignal">;
  /** Mutated in place (assistant + tool messages appended). */
  messages: ChatMessage[];
  tools: Tool[];
  /**
   * Cap tool→continue rounds. `null` / omit = unlimited.
   * At the cap, one text-only stream is requested and tools are not executed.
   */
  maxSteps?: number | null;
  executeTool: (
    tool: Tool,
    args: Record<string, unknown>,
    call: AgentLoopToolCall,
  ) => Promise<ContextItem[]>;
  onStep?: (step: AgentLoopStep) => void | Promise<void>;
  missingToolMessage?: (name: string) => string;
  /**
   * Compact history after each tool step (HL-16). Default on (heuristic).
   * Pass `false` to disable (tiny unit tests).
   */
  compact?: false | AgentLoopCompactor;
  /**
   * Identical-tool / fail-streak cap (HL-11). Default 3.
   * `null` / `0` disables. Rebuild tools fingerprint gcc/oops signatures.
   */
  doomLoopThreshold?: number | null;
  /**
   * Consecutive readonly tools in one turn run concurrently (GUI product path).
   * Default on. Writes, missing tools, and `await_shell`/`pty_read` kills stay
   * sequential. Pass `false` to force one-at-a-time (tiny unit tests).
   */
  parallelReadonly?: boolean;
  /**
   * Called before each tool executes. Default allow (eval / YOLO).
   * Return `deny` to skip the call; throw a cancelled ToolCallError to abort.
   * Jev does not participate in this decision.
   */
  approveTool?: (
    tool: Tool,
    args: Record<string, unknown>,
    call: AgentLoopToolCall,
  ) => Promise<"allow" | "deny">;
  /**
   * Callers only (`approveTool` is authoritative). The loop does not
   * block tools from this field.
   */
  permissionMode?: PermissionMode;
  /**
   * K-064: when the model names a tool that is not in `tools` yet
   * (deferred catalog), return it to execute this call. Returning a
   * tool should also push it onto `tools` for later rounds.
   */
  resolveMissingTool?: (name: string) => Tool | undefined;
  /** Default true: a cancelled tool stops the loop instead of continuing. */
  abortOnCancelled?: boolean;
  /** Streamed assistant/thinking chunks (GUI token streaming). */
  onChunk?: (chunk: ChatMessage) => void | Promise<void>;
  /** After a hydrated assistant turn is appended, before tools run. */
  onAssistant?: (
    assistant: AssistantChatMessage,
    toolCalls: AgentLoopToolCall[],
  ) => void | Promise<void>;
  /** Prompt log from each `streamChat` (GUI cost/devdata). */
  onPromptLog?: (log: PromptLog) => void | Promise<void>;
  /**
   * Seed doom-loop history (GUI resume after a permission wait that left
   * the thunk). Omit for a fresh loop.
   */
  initialDoomCalls?: DoomLoopCall[];
  /**
   * When the last cargo/compile/test oracle in this turn is red, a no-tool
   * assistant message is not `completed` (RL-20). Honor max-steps / abort.
   * Extra hold rounds are capped by `MAX_ORACLE_HOLD_ROUNDS`.
   * Three identical hold signatures stop earlier with `doom_loop`.
   */
  holdCompletionWhileOracleRed?: boolean;
  /**
   * When a task plan still has pending/in_progress steps, a no-tool
   * assistant message is not `completed`. Same as oracle-red: keep
   * going until remaining is 0, max-steps, abort, `MAX_PLAN_HOLD_ROUNDS`,
   * or `PLAN_HOLD_STUCK_THRESHOLD` identical replies. Default on.
   * Pass `false` to disable.
   */
  holdCompletionWhilePlanOpen?: boolean;
  /** Fired when a no-tool reply is held for a red oracle or an open plan. */
  onHold?: (hold: AgentLoopHold) => void | Promise<void>;
  /** Session whose builtin_plan store should drive hold-completion. */
  sessionId?: string;
  /** Retry transient stream failures with backoff (K-011). `false` disables. */
  retry?: StreamRetryOptions | false;
  /** Optional fallback model used after `retry.fallbackAfter` failed attempts. */
  fallbackLlm?: Pick<ToolExtras, "llm">["llm"];
  /** "retrying (2/4)" state for the UI. Discard partial output of the failed attempt. */
  onRetry?: (event: StreamRetryEvent) => void | Promise<void>;
}

/** History compact function used between agent steps. */
export interface AgentLoopCompactor {
  (messages: ChatMessage[]): Promise<ChatMessage[]> | ChatMessage[];
  /** Feed provider-reported prompt tokens so the next compact uses a calibrated window. */
  observeUsage(reportedPromptTokens: number, messages: ChatMessage[]): void;
}

export { LLM_COMPACT_TOOL_THRESHOLD };

export function createAgentLoopCompactor(
  llm: Pick<ToolExtras, "llm">["llm"],
  tools?: Tool[],
  sessionId?: string,
): AgentLoopCompactor {
  let ratio = 1;
  resolveMemoryWindow({ llm, remember: true });
  const functionTokensFor = (model: string) =>
    countFunctionTokens(tools, model);
  async function compact(messages: ChatMessage[]): Promise<ChatMessage[]> {
    const window = resolveContextWindow(llm);
    // A ratio > 1 means the provider counts more tokens than we do: shrink the window.
    const effective = Math.floor(window.contextLength / ratio);
    const canComplete = typeof llm.complete === "function";
    const result = await compactMessagesAsync(
      messages,
      window.model,
      effective,
      Math.min(window.maxTokens, Math.floor(effective / 4)),
      functionTokensFor(window.model),
      350,
      {
        maxHistoryRatio: COMPACT_TRIGGER_RATIO,
        useLlmSummarization: canComplete,
        llmSummarizationMinDroppableTools: LLM_COMPACT_TOOL_THRESHOLD,
        sessionId,
      },
      canComplete
        ? (prompt, signal) => llm.complete(prompt, signal)
        : undefined,
    );
    const scope = getTurnScope();
    scope.lastCompactionResult = result;
    scope.compactionRan = true;
    return result.messages;
  }
  function observeUsage(reported: number, messages: ChatMessage[]): void {
    const window = resolveContextWindow(llm);
    // Provider promptTokens includes tool schemas. System injects already sit
    // in `messages`, so only add functionTokens or the ratio clamps to 3.0
    // on the first tool-using turn and shrinks the window to 1/3.
    const estimated =
      totalMessageTokens(messages, window.model) +
      functionTokensFor(window.model);
    ratio = calibrationRatio(reported, estimated);
  }
  return Object.assign(compact, { observeUsage });
}

function lastUserMessageText(messages: ChatMessage[]): string {
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].role === "user") {
      return renderChatMessage(messages[i]);
    }
  }
  return "";
}

function resolveDoomLoopThresholdOption(
  raw: number | null | undefined,
): number | null {
  if (raw === 0 || raw === null) {
    return null;
  }
  if (typeof raw === "number" && Number.isFinite(raw) && raw >= 2) {
    return Math.min(Math.floor(raw), 20);
  }
  return DEFAULT_DOOM_LOOP_THRESHOLD;
}

function resultToDoomCall(result: AgentLoopToolResult): DoomLoopCall {
  return {
    name: result.name,
    args: result.args,
    output: renderContextItems(result.output),
    items: result.output,
    ok: result.ok,
  };
}

function pendingDoomCall(call: AgentLoopToolCall): DoomLoopCall {
  return {
    name: call.name,
    args: call.args,
    output: "",
    ok: true,
  };
}

function injectSystemInstruction(messages: ChatMessage[], text: string): void {
  const trimmed = text.trim();
  if (!trimmed) {
    return;
  }
  const marker = trimmed.slice(0, 48);
  for (const msg of messages) {
    if (
      msg.role === "system" &&
      typeof msg.content === "string" &&
      msg.content.includes(marker)
    ) {
      return;
    }
  }
  // Tail inject: mutating messages[0] would bust the KV-cache prefix.
  messages.push({ role: "system", content: trimmed });
}

function doomBlockedResult(
  call: AgentLoopToolCall,
  hit: DoomLoopHit,
): AgentLoopToolResult {
  const content = buildDoomLoopBlockedMessage(hit);
  return {
    name: call.name,
    args: call.args,
    output: [
      {
        name: "Agent",
        description: "doom-loop",
        content,
      },
    ],
    ok: false,
    error: "doom_loop",
  };
}

function approvalDeniedResult(call: AgentLoopToolCall): AgentLoopToolResult {
  return {
    name: call.name,
    args: call.args,
    output: [
      {
        name: "Agent",
        description: "permission-denied",
        content:
          "Blocked: this tool was not approved. The call was not executed. Continue with a different approach or wait for the user.",
      },
    ],
    ok: false,
    error: "permission_denied",
  };
}

export function mergeToolCallDeltas(
  existing: ToolCallDelta[],
  incoming: ToolCallDelta[],
): ToolCallDelta[] {
  const next: ToolCallDelta[] = existing.map((toolCall) => ({
    ...toolCall,
    function: {
      name: toolCall.function?.name ?? "",
      arguments: toolCall.function?.arguments ?? "",
    },
  }));

  for (const delta of incoming) {
    let target = -1;
    if (typeof delta.index === "number" && delta.index >= 0) {
      target = delta.index;
    } else if (delta.id) {
      target = next.findIndex((toolCall) => toolCall.id === delta.id);
    }
    if (target < 0) {
      target = next.length;
    }
    while (next.length <= target) {
      next.push({
        type: "function",
        function: { name: "", arguments: "" },
      });
    }
    const current = next[target];
    if (delta.id) {
      current.id = delta.id;
    }
    if (delta.type) {
      current.type = delta.type;
    }
    if (typeof delta.index === "number") {
      current.index = delta.index;
    }
    current.function = {
      name: delta.function?.name || current.function?.name || "",
      arguments:
        (current.function?.arguments ?? "") +
        (delta.function?.arguments ?? ""),
    };
  }

  return next;
}

export function parseToolArgs(raw: string | undefined): Record<string, unknown> {
  if (!raw?.trim()) {
    return {};
  }
  try {
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? parsed
      : {};
  } catch {
    return {};
  }
}

/**
 * Parse model arguments without hiding failure. Valid JSON is used as-is;
 * malformed JSON goes through the same repair the GUI path uses (trailing
 * commas, single quotes, fences, missing braces). When nothing usable can be
 * recovered the result carries an `InvalidJson` error, so the model is told
 * its call was malformed instead of seeing a misleading "missing parameter"
 * for an empty `{}`.
 */
export function parseToolArgsChecked(
  raw: string | undefined,
  toolName: string,
  tool?: Tool,
): { args: Record<string, unknown>; error?: ToolCallError } {
  if (!raw?.trim()) {
    return { args: {} };
  }
  try {
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return { args: parsed };
    }
  } catch {
    const repaired = repairJsonArgs(raw);
    if (Object.keys(repaired).length > 0) {
      // Repaired JSON missing required params = a cut-off call, not a typo.
      const missing = getRequiredToolParams(toolName, tool).filter((param) =>
        isMissingToolArg(repaired[param]),
      );
      if (missing.length > 0) {
        return {
          args: repaired,
          error: truncatedArgsError(
            toolName,
            new ToolCallError({
              code: ToolCallErrorCode.MISSING_REQUIRED_PARAM,
              message: "missing",
              toolName,
              context: { missingParams: missing, receivedParams: Object.keys(repaired) },
            }),
          ),
        };
      }
      return { args: repaired };
    }
  }
  return {
    args: {},
    error: new ToolCallError({
      code: ToolCallErrorCode.ARGUMENT_PARSE_ERROR,
      message: `Tool arguments for "${toolName}" are not a valid JSON object: ${raw.slice(0, 120)}${raw.length > 120 ? "…" : ""}`,
      toolName,
      retryable: false,
      context: { category: "InvalidJson", rawLength: raw.length },
    }),
  };
}

export function toolErrorContextItems(
  name: string,
  error: unknown,
): ContextItem[] {
  const err =
    error instanceof ToolCallError
      ? error
      : error instanceof Error
        ? error
        : new Error(String(error));
  const detail =
    error instanceof ToolCallError
      ? formatToolErrorForModel(error)
      : `ERROR: ${err.message}`;
  return [
    {
      name: "Tool Call Error",
      description: "failed",
      content: `Tool call "${name}" failed:\n\n${detail}`,
    },
  ];
}

export function isCancelledToolError(error: unknown): boolean {
  return (
    error instanceof ToolCallError &&
    error.code === ToolCallErrorCode.CANCELLED
  );
}

export interface CollectTurnHooks {
  onChunk?: (chunk: ChatMessage) => void | Promise<void>;
  onPromptLog?: (log: PromptLog) => void | Promise<void>;
  /** Transient-failure retry (K-011). `false` disables. Default on. */
  retry?: StreamRetryOptions | false;
  /** Model used once `retry.fallbackAfter` attempts failed on the primary. */
  fallbackLlm?: Pick<ToolExtras, "llm">["llm"];
  /**
   * Fired before waiting to retry. Anything streamed by the failed attempt
   * must be discarded by the UI; the round restarts from scratch.
   */
  onRetry?: (event: StreamRetryEvent) => void | Promise<void>;
}

/**
 * `gen.next()` that also settles when `signal` aborts, so Stop works even if a
 * provider never looks at the signal (hung socket, buffering proxy). Resolves
 * `{ aborted: true }` and closes the generator in the background.
 */
async function nextUnlessAborted<T, R>(
  gen: AsyncGenerator<T, R>,
  signal: AbortSignal,
): Promise<IteratorResult<T, R> | { aborted: true }> {
  if (signal.aborted) {
    void gen.return(undefined as R).catch(() => undefined);
    return { aborted: true };
  }
  let onAbort: (() => void) | undefined;
  const aborted = new Promise<{ aborted: true }>((resolve) => {
    onAbort = () => resolve({ aborted: true });
    signal.addEventListener("abort", onAbort, { once: true });
  });
  const pending = gen.next();
  try {
    const result = await Promise.race([pending, aborted]);
    if ("aborted" in result) {
      // Do not leave an unhandled rejection from the abandoned read.
      pending.catch(() => undefined);
      void gen.return(undefined as R).catch(() => undefined);
    }
    return result;
  } finally {
    if (onAbort) {
      signal.removeEventListener("abort", onAbort);
    }
  }
}

export async function collectAssistantTurn(
  extras: Pick<ToolExtras, "llm" | "abortSignal">,
  messages: ChatMessage[],
  tools: Tool[] | undefined,
  hooks?: CollectTurnHooks,
): Promise<AssistantChatMessage> {
  const signal = extras.abortSignal ?? new AbortController().signal;
  const retry = resolveStreamRetry(hooks?.retry);
  const maxAttempts = retry?.maxAttempts ?? 1;
  let content = "";
  let toolCalls: ToolCallDelta[] = [];

  for (let attempt = 1; !signal.aborted; attempt++) {
    // Each attempt starts clean so a dropped stream never leaks a partial call.
    content = "";
    toolCalls = [];
    let streamedAnything = false;
    const useFallback =
      !!retry && !!hooks?.fallbackLlm && attempt > retry.fallbackAfter;
    const llm = useFallback ? hooks!.fallbackLlm! : extras.llm;
    try {
      const gen = llm.streamChat(messages, signal, { tools });
      let next = await nextUnlessAborted(gen, signal);
      while (!("aborted" in next) && !next.done) {
        if (signal.aborted) {
          break;
        }
        const chunk = next.value;
        streamedAnything = true;
        await hooks?.onChunk?.(chunk);
        if (chunk.role === "assistant") {
          if (typeof chunk.content === "string") {
            content += chunk.content;
          }
          if (chunk.toolCalls?.length) {
            toolCalls = mergeToolCallDeltas(toolCalls, chunk.toolCalls);
          }
        }
        next = await nextUnlessAborted(gen, signal);
      }
      if (!("aborted" in next) && next.done && next.value) {
        await hooks?.onPromptLog?.(next.value);
      }
      break;
    } catch (error) {
      if (signal.aborted) {
        // Stop: providers reject with AbortError. Keep what streamed so far.
        break;
      }
      if (
        !retry ||
        signal.aborted ||
        attempt >= maxAttempts ||
        !isTransientStreamError(error)
      ) {
        throw error;
      }
      const delayMs = computeRetryDelayMs(attempt, error, retry);
      await hooks?.onRetry?.({
        attempt: attempt + 1,
        maxAttempts,
        delayMs,
        error: formatError(error).slice(0, 300),
        usingFallback:
          !!hooks?.fallbackLlm && attempt + 1 > retry.fallbackAfter,
        discardedPartial: streamedAnything,
      });
      await retry.sleep(delayMs, signal);
    }
  }

  const hydrated = hydrateAssistantTextToolCalls(content, toolCalls);
  const assistant: AssistantChatMessage = {
    role: "assistant",
    content: hydrated.content,
  };
  if (hydrated.toolCalls.length) {
    assistant.toolCalls = hydrated.toolCalls;
  }
  return assistant;
}

function describeMissingTool(name: string): string {
  return `Tool "${name}" is not available.`;
}

function formatError(error: unknown): string {
  if (error instanceof ToolCallError) {
    return `${error.code}: ${error.message}`;
  }
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

function isOracleHoldContent(text: string): boolean {
  return text.includes(ORACLE_HOLD_MARKER) || text.includes(PLAN_HOLD_MARKER);
}

function buildDiagnosticsHeaderErrors(text: string): number | undefined {
  const match = text.match(/Build diagnostics:\s+(\d+)\s+error/i);
  return match ? Number(match[1]) : undefined;
}

function isOracleTranscript(
  text: string,
  parsed: ReturnType<typeof parseBuildOutput>,
): boolean {
  return /Build diagnostics/i.test(text) || parsed.diagnostics.length > 0;
}

export interface LastOracle {
  text: string;
  parsed: ReturnType<typeof parseBuildOutput>;
  headerErrors: number | undefined;
}

/** Last compiler/test oracle transcript (RL-20). Tool results only. */
export function lastOracle(messages: ChatMessage[]): LastOracle | undefined {
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i]?.role !== "tool") {
      continue;
    }
    const text = renderChatMessage(messages[i]);
    if (isOracleHoldContent(text)) {
      continue;
    }
    const parsed = parseBuildOutput(text);
    const headerErrors = buildDiagnosticsHeaderErrors(text);
    if (!isOracleTranscript(text, parsed) && headerErrors === undefined) {
      continue;
    }
    return { text, parsed, headerErrors };
  }
  return undefined;
}

/** Last compiler/test oracle transcript (RL-20). Skips hold injections. */
export function lastOracleText(messages: ChatMessage[]): string | undefined {
  return lastOracle(messages)?.text;
}

/** Last compiler/test oracle in the transcript (RL-20). */
export function lastOracleErrorCount(messages: ChatMessage[]): number {
  const oracle = lastOracle(messages);
  if (!oracle) {
    return 0;
  }
  return Math.max(oracle.parsed.errors.length, oracle.headerErrors ?? 0);
}

/** gcc/test fingerprint of the last oracle, or `ok` when none/clean. */
export function lastOracleDiagnosticSignature(
  messages: ChatMessage[],
): string {
  const oracle = lastOracle(messages);
  return oracle ? diagnosticSignature(oracle.text) : "ok";
}

/**
 * One Agent cycle: stream → tools → append → repeat until text-only, cap, abort, or doom-loop.
 */
function systemOccupancyTokens(messages: ChatMessage[], llm: unknown): number {
  const model = (llm as { model?: string } | undefined)?.model ?? "";
  const text = messages
    .filter((m) => m.role === "system")
    .map((m) => renderChatMessage(m))
    .join("\n");
  return countRoutedTokensWithMargin(text, { llm, model });
}

export async function runAgentLoop(
  options: AgentLoopOptions,
): Promise<AgentLoopResult> {
  // Always fork: a subagent must not reuse the parent store (compaction /
  // JEV / injects). `enteringLoop` is set on the child store then cleared
  // so a nested `runAgentLoop` forks again instead of recursing forever.
  if (!getTurnScope().enteringLoop) {
    return runWithTurnScopeAsync(() => {
      const scope = getTurnScope();
      scope.enteringLoop = true;
      scope.compactionRan = false;
      scope.lastCompactionResult = null;
      return runAgentLoop(options);
    });
  }
  getTurnScope().enteringLoop = false;
  const fit = fitWindowForCall({
    llm: options.extras.llm,
    fallbackLlm: options.fallbackLlm,
    systemTokens: systemOccupancyTokens(options.messages, options.extras.llm),
  });
  if (fit.error) {
    return {
      stoppedReason: "error",
      steps: 0,
      summary: fit.error,
      messages: options.messages,
    };
  }
  if (fit.rerouted && fit.llm) {
    (options.extras as { llm: typeof options.extras.llm }).llm = fit.llm as typeof options.extras.llm;
  }
  resolveMemoryWindow({ llm: options.extras.llm, remember: true });
  const maxSteps = options.maxSteps === undefined ? null : options.maxSteps;
  const abortOnCancelled = options.abortOnCancelled !== false;
  const parallelReadonly = options.parallelReadonly !== false;
  const doomThreshold = resolveDoomLoopThresholdOption(options.doomLoopThreshold);
  const holdPlanOpen = options.holdCompletionWhilePlanOpen !== false;
  let oracleHoldRounds = 0;
  let lastOracleHoldSig: string | undefined;
  let oracleHoldSameStreak = 0;
  let planHoldRounds = 0;
  let lastPlanHoldText: string | undefined;
  let planHoldSameStreak = 0;
  const compactFn =
    options.compact === false
      ? undefined
      : options.compact ??
        createAgentLoopCompactor(
          options.extras.llm,
          options.tools,
          options.sessionId,
        );
  const messages = options.messages;
  const doomCalls: DoomLoopCall[] = [...(options.initialDoomCalls ?? [])];
  let lastText = "";
  let steps = 0;
  const streamHooks: CollectTurnHooks = {
    onChunk: options.onChunk,
    retry: options.retry,
    fallbackLlm: options.fallbackLlm,
    onRetry: options.onRetry,
    onPromptLog: async (log: PromptLog) => {
      const usage = (log as { usage?: { promptTokens?: number } }).usage;
      if (usage?.promptTokens && compactFn) {
        compactFn.observeUsage(usage.promptTokens, messages);
      }
      await options.onPromptLog?.(log);
    },
  };

  const finish = (
    stoppedReason: AgentLoopStoppedReason,
    summary = lastText,
  ): AgentLoopResult => ({
    stoppedReason,
    steps,
    summary: summary.trim() || lastText || "(no summary)",
    messages,
  });

  const maybeCompact = async () => {
    if (!compactFn) {
      return;
    }
    const compacted = await compactFn(messages);
    if (compacted !== messages) {
      messages.length = 0;
      messages.push(...compacted);
    }
  };

  const finishDoomLoop = async (
    hit: DoomLoopHit,
  ): Promise<AgentLoopResult> => {
    injectSystemInstruction(messages, buildDoomLoopSummaryInstruction(hit));
    const assistant = await collectAssistantTurn(
      options.extras,
      messages,
      undefined,
      streamHooks,
    );
    lastText = renderChatMessage(assistant).trim() || lastText;
    return finish(
      "doom_loop",
      lastText ||
        `Doom loop (${hit.kind}, ${hit.toolName ?? "tools"} ×${hit.count}).`,
    );
  };

  try {
    const existingHit = await detectDoomLoopWithJev(doomCalls, {
      threshold: doomThreshold,
      userMessage: lastUserMessageText(messages),
      abortSignal: options.extras.abortSignal,
    });
    if (existingHit) {
      return await finishDoomLoop(existingHit);
    }

    while (true) {
      if (options.extras.abortSignal?.aborted) {
        return finish("aborted", lastText || "Aborted.");
      }

      const atCap = maxSteps !== null && steps >= maxSteps;
      if (atCap) {
        injectSystemInstruction(
          messages,
          [
            `[Agent max steps] You have reached the maximum of ${maxSteps} tool rounds for this turn.`,
            "Do not call any tools.",
            "Summarize what you accomplished, what is still unfinished, and the recommended next steps for the user.",
          ].join(" "),
        );
      }
      const assistant = await collectAssistantTurn(
        options.extras,
        messages,
        atCap ? undefined : options.tools,
        streamHooks,
      );
      lastText = renderChatMessage(assistant).trim() || lastText;
      if (options.extras.abortSignal?.aborted) {
        return finish("aborted", lastText || "Aborted.");
      }
      const toolCalls = (assistant.toolCalls ?? []).filter(
        (call) => call.function?.name,
      );
      const parsedCalls: AgentLoopToolCall[] = toolCalls.map((call) => {
        const requested = resolveBuiltInToolCall(call.function?.name ?? "", {});
        const { args, error: argsError } = parseToolArgsChecked(
          call.function?.arguments,
          requested || (call.function?.name ?? ""),
          options.tools.find((item) => item.function.name === requested),
        );
        const name = resolveBuiltInToolCall(call.function?.name ?? "", args);
        if (call.function && name && name !== call.function.name) {
          call.function.name = name;
        }
        return {
          id: call.id,
          name,
          args,
          rawArguments: call.function?.arguments,
          argsError,
        };
      });
      await options.onAssistant?.(assistant, parsedCalls);

      if (atCap) {
        return finish(
          "max_steps",
          lastText ||
            `Reached max steps (${maxSteps}) without a final summary.`,
        );
      }

      if (toolCalls.length === 0) {
        const oracle = lastOracle(messages);
        const oracleErrors = oracle
          ? Math.max(oracle.parsed.errors.length, oracle.headerErrors ?? 0)
          : 0;
        if (
          options.holdCompletionWhileOracleRed &&
          oracleErrors > 0 &&
          oracleHoldRounds < MAX_ORACLE_HOLD_ROUNDS
        ) {
          oracleHoldRounds += 1;
          const holdSig = oracle
            ? diagnosticSignature(oracle.text)
            : "ok";
          if (holdSig !== "ok" && holdSig === lastOracleHoldSig) {
            oracleHoldSameStreak += 1;
          } else {
            oracleHoldSameStreak = holdSig === "ok" ? 0 : 1;
            lastOracleHoldSig = holdSig === "ok" ? undefined : holdSig;
          }
          messages.push(assistant);
          messages.push({
            role: "system",
            content: `${ORACLE_HOLD_MARKER}: ${oracleErrors} error(s). Continue or ask the user. Do not treat this as done.`,
          });
          await options.onHold?.({ kind: "oracle", errors: oracleErrors });
          steps += 1;
          if (
            doomThreshold !== null &&
            oracleHoldSameStreak >= ORACLE_HOLD_STUCK_THRESHOLD
          ) {
            return await finishDoomLoop({
              kind: "oracle_stuck",
              threshold: ORACLE_HOLD_STUCK_THRESHOLD,
              count: oracleHoldSameStreak,
              fingerprint: `oracle_stuck::${holdSig}`,
            });
          }
          continue;
        }
        const openPlan = resolveOpenPlan({
          sessionId: options.sessionId,
          messages,
        });
        const planRemaining = openPlan ? countPlanRemaining(openPlan) : 0;
        if (
          holdPlanOpen &&
          openPlan &&
          planRemaining > 0 &&
          planHoldRounds < MAX_PLAN_HOLD_ROUNDS
        ) {
          const holdText = lastText.trim() || "(empty)";
          planHoldRounds += 1;
          if (holdText === lastPlanHoldText) {
            planHoldSameStreak += 1;
          } else {
            planHoldSameStreak = 1;
            lastPlanHoldText = holdText;
          }
          messages.push(assistant);
          messages.push({
            role: "system",
            content: buildPlanHoldInstruction(openPlan),
          });
          await options.onHold?.({ kind: "plan", remaining: planRemaining });
          steps += 1;
          if (
            doomThreshold !== null &&
            planHoldSameStreak >= PLAN_HOLD_STUCK_THRESHOLD
          ) {
            return await finishDoomLoop({
              kind: "plan_stuck",
              threshold: PLAN_HOLD_STUCK_THRESHOLD,
              count: planHoldSameStreak,
              fingerprint: `plan_stuck::${holdText.slice(0, 80)}`,
            });
          }
          continue;
        }
        return finish("completed");
      }

      messages.push(assistant);
      steps += 1;

      const results: AgentLoopToolResult[] = [];
      let doomHit: DoomLoopHit | null = null;

      const findTool = (name: string): Tool | undefined =>
        options.tools.find((item) => item.function.name === name);

      const callCanParallel = (call: AgentLoopToolCall): boolean =>
        parallelReadonly && canRunToolInParallel(findTool(call.name), call.args);

      const pendingHitFor = (extra: DoomLoopCall[]): DoomLoopHit | null =>
        detectDoomLoop([...doomCalls, ...extra], { threshold: doomThreshold });

      const pushResult = (result: AgentLoopToolResult, call: AgentLoopToolCall) => {
        results.push(result);
        doomCalls.push(resultToDoomCall(result));
        messages.push({
          role: "tool",
          content: renderContextItems(result.output),
          toolCallId: call.id ?? call.name,
        });
      };

      const blockRemaining = (fromIndex: number, hit: DoomLoopHit) => {
        for (let i = fromIndex; i < parsedCalls.length; i++) {
          pushResult(doomBlockedResult(parsedCalls[i], hit), parsedCalls[i]);
        }
      };

      const finishAborted = async (summary: string) => {
        await options.onStep?.({
          assistant,
          toolCalls: parsedCalls,
          results,
        });
        return finish("aborted", lastText || summary);
      };

      const missingResult = (call: AgentLoopToolCall): AgentLoopToolResult => {
        const error =
          options.missingToolMessage?.(call.name) ??
          describeMissingTool(call.name);
        return {
          name: call.name,
          args: call.args,
          output: [
            {
              name: "Agent",
              description: "Tool not available",
              content: error,
            },
          ],
          ok: false,
          error,
        };
      };

      const runExecute = async (
        tool: Tool,
        call: AgentLoopToolCall,
      ): Promise<{ result: AgentLoopToolResult; cancelled: boolean }> => {
        try {
          const output = await options.executeTool(tool, call.args, call);
          return {
            cancelled: false,
            result: {
              name: call.name,
              args: call.args,
              output,
              ok: true,
            },
          };
        } catch (err) {
          return {
            cancelled: isCancelledToolError(err),
            result: {
              name: call.name,
              args: call.args,
              output: toolErrorContextItems(call.name, err),
              ok: false,
              error: formatError(err),
            },
          };
        }
      };

      const approveCall = async (
        tool: Tool,
        call: AgentLoopToolCall,
      ): Promise<{ result: AgentLoopToolResult; cancelled: boolean } | null> => {
        if (!options.approveTool) {
          return null;
        }
        try {
          const decision = await options.approveTool(tool, call.args, call);
          if (decision === "deny") {
            return {
              cancelled: false,
              result: approvalDeniedResult(call),
            };
          }
          return null;
        } catch (err) {
          return {
            cancelled: isCancelledToolError(err),
            result: {
              name: call.name,
              args: call.args,
              output: toolErrorContextItems(call.name, err),
              ok: false,
              error: formatError(err),
            },
          };
        }
      };

      const settleWave = async (
        wave: AgentLoopToolCall[],
      ): Promise<Array<{ result: AgentLoopToolResult; cancelled: boolean }>> => {
        const out: Array<{
          result: AgentLoopToolResult;
          cancelled: boolean;
        } | null> = wave.map(() => null);
        const runnable: Array<{ index: number; tool: Tool; call: AgentLoopToolCall }> =
          [];

        for (let i = 0; i < wave.length; i++) {
          const call = wave[i];
          const tool =
            findTool(call.name) ?? options.resolveMissingTool?.(call.name);
          if (!tool) {
            out[i] = { cancelled: false, result: missingResult(call) };
            continue;
          }
          if (call.argsError) {
            out[i] = {
              cancelled: false,
              result: {
                name: call.name,
                args: call.args,
                output: toolErrorContextItems(call.name, call.argsError),
                ok: false,
                error: formatError(call.argsError),
              },
            };
            continue;
          }
          const denied = await approveCall(tool, call);
          if (denied) {
            out[i] = denied;
            continue;
          }
          runnable.push({ index: i, tool, call });
        }

        const ran = await Promise.all(
          runnable.map((item) => runExecute(item.tool, item.call)),
        );
        ran.forEach((settled, j) => {
          out[runnable[j].index] = settled;
        });
        return out.map((item, i) => {
          if (item) {
            return item;
          }
          return {
            cancelled: false,
            result: missingResult(wave[i]),
          };
        });
      };

      const expandWave = (
        from: number,
      ): { end: number } => {
        const first = parsedCalls[from];
        if (!callCanParallel(first)) {
          return { end: from + 1 };
        }
        const pending: DoomLoopCall[] = [pendingDoomCall(first)];
        let end = from + 1;
        while (end < parsedCalls.length) {
          const next = parsedCalls[end];
          if (!callCanParallel(next)) {
            break;
          }
          if (pendingHitFor([...pending, pendingDoomCall(next)])) {
            break;
          }
          pending.push(pendingDoomCall(next));
          end += 1;
        }
        return { end };
      };

      let index = 0;
      while (index < parsedCalls.length) {
        if (options.extras.abortSignal?.aborted) {
          return finishAborted("Aborted.");
        }

        const pendingHit = pendingHitFor([pendingDoomCall(parsedCalls[index])]);
        if (pendingHit) {
          doomHit = pendingHit;
          blockRemaining(index, pendingHit);
          break;
        }

        const { end } = expandWave(index);
        const wave = parsedCalls.slice(index, end);
        const settled = await settleWave(wave);

        let cancelledInWave = false;
        for (let offset = 0; offset < wave.length; offset++) {
          const { result, cancelled } = settled[offset];
          pushResult(result, wave[offset]);
          if (cancelled) {
            cancelledInWave = true;
          }
        }
        if (abortOnCancelled && cancelledInWave) {
          return finishAborted("Aborted mid-tool.");
        }

        index = end;
      }

      if (!doomHit) {
        doomHit = await detectDoomLoopWithJev(doomCalls, {
          threshold: doomThreshold,
          userMessage: lastUserMessageText(messages),
          abortSignal: options.extras.abortSignal,
        });
      }

      await options.onStep?.({
        assistant,
        toolCalls: parsedCalls,
        results,
      });

      await maybeCompact();

      if (doomHit) {
        return finishDoomLoop(doomHit);
      }
    }
  } catch (error) {
    return finish(
      "error",
      `Agent loop error: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}
