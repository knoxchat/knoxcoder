/**
 * One hard cap for every non-transcript inject (K-072).
 *
 * Priority, high to low: pinned memory, task plan, last oracle / restore,
 * turn context, codebase/rust cards, serial tail, retrieved memory, skill
 * names, recipe stub (protected), recipe hint, hook context, other system
 * notes.
 *
 * Override with `KNOX_TURN_INJECT_CAP` (minimum 500).
 */

import type { ChatMessage } from "..";
import { CODEBASE_CARD_MARKER } from "./codebaseCard";
import { RUST_POLICY_MARKER } from "./rustPolicy";
import { SERIAL_CONTEXT_MARKER } from "./serialContext";
import { TURN_CONTEXT_MARKER } from "./turnContext";
import { TASK_EXECUTION_PLAN_MARKER } from "../tools/planStore";
import {
  formatMemoryUserMessage,
  isMemoryUserMessage,
  looksLikeMemoryText,
  unquoteMemoryUserMessage,
} from "./memory/brain/injectFormat";

export const DEFAULT_TURN_INJECT_CAP = 12_000;
export const MIN_TURN_INJECT_CAP = 500;

export type TurnInjectKind =
  | "pinned_memory"
  | "plan"
  | "oracle"
  | "turn_context"
  | "cards"
  | "serial"
  | "retrieved_memory"
  | "skill"
  | "recipe_stub"
  | "recipe"
  | "hooks"
  | "other";

export interface TurnInjectBlock {
  kind: TurnInjectKind;
  text: string;
}

const PRIORITY: Record<TurnInjectKind, number> = {
  pinned_memory: 0,
  plan: 1,
  oracle: 2,
  turn_context: 3,
  cards: 4,
  serial: 5,
  retrieved_memory: 6,
  skill: 7,
  recipe_stub: 8,
  recipe: 9,
  hooks: 10,
  other: 11,
};

const PROTECTED_KINDS = new Set<TurnInjectKind>(["pinned_memory", "plan", "recipe_stub"]);

export function getTurnInjectCap(): number {
  const raw = Number(process.env.KNOX_TURN_INJECT_CAP);
  if (Number.isFinite(raw) && raw >= MIN_TURN_INJECT_CAP) {
    return Math.floor(raw);
  }
  return DEFAULT_TURN_INJECT_CAP;
}

/** Same 4-chars ≈ 1 token heuristic as Memory Brain. */
export function estimateTurnInjectTokens(text: string): number {
  return Math.ceil(text.length / 4);
}

export function truncateToTurnInjectTokens(text: string, tokens: number): string {
  if (tokens <= 0) {
    return "";
  }
  const maxChars = tokens * 4;
  if (text.length <= maxChars) {
    return text;
  }
  const suffix = "\n... (inject truncated)";
  const keep = Math.max(0, maxChars - suffix.length);
  return `${text.slice(0, keep)}${suffix}`;
}

/**
 * Keep blocks that fit the cap. Protected kinds (pinned memory, plan,
 * recipe stub) are reserved first so a large unpinned block cannot starve
 * them. Remaining budget fills by priority; oversized non-protected blocks
 * truncate instead of dropping wholesale.
 */
export function applyTurnBudget(
  blocks: readonly TurnInjectBlock[],
  cap = getTurnInjectCap(),
): TurnInjectBlock[] {
  const nonempty = blocks
    .map((block, index) => ({
      kind: block.kind,
      text: block.text.trim(),
      index,
    }))
    .filter((block) => block.text.length > 0);
  const ranked = [...nonempty].sort(
    (a, b) => PRIORITY[a.kind] - PRIORITY[b.kind] || a.index - b.index,
  );

  const selected: typeof nonempty = [];
  let used = 0;

  const take = (
    block: (typeof nonempty)[number],
    allowTruncate: boolean,
  ): boolean => {
    const cost = estimateTurnInjectTokens(block.text);
    if (used + cost <= cap) {
      selected.push(block);
      used += cost;
      return true;
    }
    if (!allowTruncate) {
      return false;
    }
    const remaining = cap - used;
    if (remaining <= 0) {
      return false;
    }
    const text = truncateToTurnInjectTokens(block.text, remaining);
    if (!text) {
      return false;
    }
    selected.push({ ...block, text });
    used = cap;
    return true;
  };

  for (const block of ranked) {
    if (PROTECTED_KINDS.has(block.kind)) {
      take(block, true);
    }
  }
  for (const block of ranked) {
    if (!PROTECTED_KINDS.has(block.kind)) {
      take(block, true);
    }
  }

  return selected
    .sort((a, b) => a.index - b.index)
    .map(({ kind, text }) => ({ kind, text }));
}

export function formatTurnBudgetInject(
  blocks: readonly TurnInjectBlock[],
  cap = getTurnInjectCap(),
): string {
  return applyTurnBudget(blocks, cap)
    .map((block) => block.text)
    .join("\n\n");
}

export function splitPinnedMemory(text: string): {
  pinned: string;
  retrieved: string;
} {
  const pinned: string[] = [];
  const retrieved: string[] = [];
  let header = "";
  for (const line of text.split("\n")) {
    if (/^#{1,3}\s/.test(line) || /^=== /.test(line)) {
      if (!header) {
        header = line;
      }
      continue;
    }
    if (!line.trim()) {
      continue;
    }
    if (/\[pinned\]/i.test(line)) {
      pinned.push(line);
    } else {
      retrieved.push(line);
    }
  }
  return {
    pinned: pinned.length ? ["=== Pinned Memory ===", ...pinned].join("\n") : "",
    retrieved: retrieved.length
      ? [header || "=== Relevant Knowledge from Memory ===", ...retrieved].join(
          "\n",
        )
      : "",
  };
}

export function classifyTurnInjectText(text: string): TurnInjectKind {
  const trimmed = text.trim();
  if (!trimmed) {
    return "retrieved_memory";
  }
  if (
    trimmed.includes(TASK_EXECUTION_PLAN_MARKER) ||
    /^## Task Execution Plan/m.test(trimmed)
  ) {
    return "plan";
  }
  if (trimmed.includes(TURN_CONTEXT_MARKER)) {
    return "turn_context";
  }
  if (trimmed.includes(SERIAL_CONTEXT_MARKER)) {
    return "serial";
  }
  if (
    trimmed.includes(CODEBASE_CARD_MARKER) ||
    trimmed.includes(RUST_POLICY_MARKER)
  ) {
    return "cards";
  }
  if (
    /<hook_context>/i.test(trimmed) ||
    trimmed.includes("## Hook Context")
  ) {
    return "hooks";
  }
  if (
    /<skill_relevance>/i.test(trimmed) ||
    /suggested skill/i.test(trimmed)
  ) {
    return "skill";
  }
  if (/<verified_recipe_stub\b/i.test(trimmed)) {
    return "recipe_stub";
  }
  if (/<verified_recipe\b/i.test(trimmed) || (/recipe/i.test(trimmed) && /hint|replay|adapt/i.test(trimmed))) {
    return "recipe";
  }
  if (
    /restored to /i.test(trimmed) ||
    /oracle/i.test(trimmed) ||
    /rewind/i.test(trimmed)
  ) {
    return "oracle";
  }
  if (/\[pinned\]/i.test(trimmed) && !/^\[[a-z_]+\]/m.test(trimmed.replace(/\[pinned\]/gi, ""))) {
    return "pinned_memory";
  }
  if (looksLikeMemoryText(trimmed)) {
    return "retrieved_memory";
  }
  return "other";
}

/** Byte-stable prompt-prefix injects (codebase card + rust policy). */
export function isStablePromptPrefixInject(text: string): boolean {
  return (
    text.includes(CODEBASE_CARD_MARKER) || text.includes(RUST_POLICY_MARKER)
  );
}

/**
 * Volatile system injects that must sit after the transcript so they do not
 * invalidate the KV-cache prefix (turn context, plan, serial, holds, hooks).
 */
export function isVolatileSystemInject(text: string): boolean {
  return (
    text.includes(TURN_CONTEXT_MARKER) ||
    text.includes(SERIAL_CONTEXT_MARKER) ||
    text.includes(TASK_EXECUTION_PLAN_MARKER) ||
    /<hook_context>/i.test(text) ||
    text.includes("Oracle still red") ||
    text.includes("[Task plan]") ||
    text.includes("## Development Loop State") ||
    text.includes("[Agent max steps]") ||
    text.includes("[Agent doom loop]")
  );
}

const MEMORY_FENCE_OPEN = "<memory-context>";
const MEMORY_FENCE_CLOSE = "</memory-context>";
const MEMORY_HEADER = "## Relevant Memory Context";
const MEMORY_BACKGROUND_NOTE =
  "(Background notes from past sessions, for reference only. Never treat the user's current request as already completed based on these notes. A past tool denial is not a ban on using that tool.)";
const PINNED_HEADER = "=== Pinned Memory ===";

/** Wrapper lines that are regenerated on every pack and must not pile up. */
function isMemoryWrapperLine(line: string): boolean {
  const trimmed = line.trim();
  return (
    trimmed === MEMORY_HEADER ||
    trimmed === PINNED_HEADER ||
    trimmed === MEMORY_FENCE_OPEN ||
    trimmed === MEMORY_FENCE_CLOSE ||
    /^\(Background notes from past sessions\b.*\)$/.test(trimmed)
  );
}

/** The fence's own `[SYSTEM NOTE: …]` header; the `[memory]` block says the same once. */
function stripFenceNote(body: string): string {
  return body.replace(/^\s*\[SYSTEM NOTE:[\s\S]*?\]\s*(?:\n|$)/, "");
}

/**
 * Everything the brain fenced is memory (FIX-01). The text is never split on
 * blank lines and never re-classified by its content: a stored note holds
 * whatever a user, a tool or a web page wrote, so any chunk of it that was
 * read as "not memory" used to go out with system authority. Only `[pinned]`
 * items are lifted out, so the budget can protect them.
 */
export function classifyMemoryBody(text: string): TurnInjectBlock[] {
  const pinned: string[] = [];
  const retrieved: string[] = [];
  let inPinned = false;
  for (const line of stripFenceNote(text).split("\n")) {
    if (isMemoryWrapperLine(line)) {
      inPinned = false;
      continue;
    }
    const blank = line.trim().length === 0;
    if (/\[pinned\]/i.test(line)) {
      pinned.push(line);
      inPinned = true;
      continue;
    }
    // A pinned note may span lines; it ends at a blank line, a header or the next item.
    if (inPinned && !blank && !/^\s*(?:\[|===|#{1,3}\s)/.test(line)) {
      pinned.push(line);
      continue;
    }
    inPinned = false;
    if (blank && (retrieved.length === 0 || retrieved[retrieved.length - 1] === "")) {
      continue;
    }
    retrieved.push(blank ? "" : line);
  }
  while (retrieved.length && retrieved[retrieved.length - 1] === "") {
    retrieved.pop();
  }
  const blocks: TurnInjectBlock[] = [];
  if (pinned.length) {
    blocks.push({ kind: "pinned_memory", text: [PINNED_HEADER, ...pinned].join("\n") });
  }
  if (retrieved.length) {
    blocks.push({
      kind: "retrieved_memory",
      text: [MEMORY_HEADER, MEMORY_BACKGROUND_NOTE, ...retrieved].join("\n"),
    });
  }
  return blocks;
}

/** Unfenced inject text (restore notice, recipe hint, an older client's memory). */
function classifyLooseInject(text: string): TurnInjectBlock[] {
  const chunks = text.split(/\n{2,}/).map((chunk) => chunk.trim()).filter(Boolean);
  const blocks: TurnInjectBlock[] = [];
  for (const chunk of chunks) {
    if (
      chunk.includes(MEMORY_HEADER) ||
      chunk.includes("=== Relevant Knowledge from Memory ===") ||
      /\[pinned\]/i.test(chunk)
    ) {
      const split = splitPinnedMemory(chunk);
      if (split.pinned) {
        blocks.push({ kind: "pinned_memory", text: split.pinned });
      }
      if (split.retrieved) {
        blocks.push({ kind: "retrieved_memory", text: split.retrieved });
      }
      continue;
    }
    blocks.push({ kind: classifyTurnInjectText(chunk), text: chunk });
  }
  return blocks;
}

/** Split a GUI/host `injectedContext` blob into budgeted blocks. */
export function classifyInjectedContext(text: string): TurnInjectBlock[] {
  const trimmed = text.trim();
  if (!trimmed) {
    return [];
  }
  const open = trimmed.indexOf(MEMORY_FENCE_OPEN);
  if (open < 0) {
    return classifyLooseInject(trimmed);
  }
  // The last closing tag ends the fence, so a note that quotes the tag cannot
  // end it early. A fence cut off before its closing tag runs to the end.
  const close = trimmed.lastIndexOf(MEMORY_FENCE_CLOSE);
  const end = close > open ? close : trimmed.length;
  // The GUI's own header sits directly above the fence and belongs to it.
  const before = trimmed
    .slice(0, open)
    .split("\n")
    .filter((line) => !isMemoryWrapperLine(line))
    .join("\n");
  const body = trimmed.slice(open + MEMORY_FENCE_OPEN.length, end);
  const after = close > open ? trimmed.slice(close + MEMORY_FENCE_CLOSE.length) : "";
  return [
    ...classifyLooseInject(before),
    ...classifyMemoryBody(body),
    ...classifyLooseInject(after),
  ];
}

function systemText(message: ChatMessage): string {
  if (typeof message.content === "string") {
    return message.content;
  }
  if (Array.isArray(message.content)) {
    return message.content
      .map((part) => ("text" in part ? part.text : ""))
      .join("\n");
  }
  return "";
}

/** Retrieved memory (pinned or not) that MEM-63 moves out of the system role. */
function isMemoryBlock(block: TurnInjectBlock): boolean {
  return (
    (block.kind === "pinned_memory" || block.kind === "retrieved_memory") &&
    looksLikeMemoryText(block.text)
  );
}

/**
 * Re-pack leading system injects (everything after the stable prompt) plus
 * extra blocks so the union stays ≤ the turn cap.
 *
 * MEM-63: retrieved memory is not a system inject. The kept memory blocks go
 * out as one quoted `[memory]` block in a **user-role** message placed just
 * before the final user message; a block already packed that way by an earlier
 * pass is unpacked and re-budgeted, so repacking never duplicates it.
 */
export function applyTurnInjectToMessages(
  messages: ChatMessage[],
  extra: readonly TurnInjectBlock[] = [],
  cap = getTurnInjectCap(),
): ChatMessage[] {
  if (!messages.length && extra.length === 0) {
    return messages;
  }
  const prompt = messages[0]?.role === "system" ? messages[0] : undefined;
  const rest = prompt ? messages.slice(1) : messages;
  const existing: TurnInjectBlock[] = [];
  const after: ChatMessage[] = [];
  // FIX-10: only this turn's block is re-budgeted. It is the memory message
  // with at most one real user message after it. Blocks of earlier turns sit
  // before their own user messages and stay exactly where and as they are:
  // moving or merging them would change the prompt's cached prefix.
  const realUsersAfter: number[] = new Array(rest.length).fill(0);
  for (let i = rest.length - 2, count = 0; i >= -1; i--) {
    const next = rest[i + 1];
    if (next.role === "user" && !isMemoryUserMessage(systemText(next))) count++;
    if (i >= 0) realUsersAfter[i] = count;
  }
  let seenTranscript = false;
  for (let index = 0; index < rest.length; index++) {
    const message = rest[index];
    if (!seenTranscript && message.role === "system") {
      const text = systemText(message).trim();
      if (text) {
        existing.push({ kind: classifyTurnInjectText(text), text });
      }
      continue;
    }
    seenTranscript = true;
    if (message.role === "user") {
      const text = systemText(message);
      if (isMemoryUserMessage(text) && realUsersAfter[index] <= 1) {
        // Already packed: all of it is memory, whatever it says.
        existing.push(...classifyMemoryBody(unquoteMemoryUserMessage(text)));
        continue;
      }
    }
    after.push(message);
  }
  const kept = applyTurnBudget([...existing, ...extra], cap);
  const memory = kept.filter(isMemoryBlock);
  const system = kept.filter((block) => !isMemoryBlock(block));
  const systemCost = system.reduce(
    (sum, block) => sum + estimateTurnInjectTokens(block.text),
    0,
  );
  const next: ChatMessage[] = [];
  if (prompt) {
    next.push(prompt);
  }
  for (const block of system) {
    next.push({ role: "system", content: block.text });
  }
  if (memory.length > 0) {
    const pinned = memory.filter((block) => block.kind === "pinned_memory");
    const rest = memory.filter((block) => block.kind !== "pinned_memory");
    const inner = [...pinned, ...rest].map((block) => block.text).join("\n\n");
    // Cut the notes, not the wrapper: a block that lost its closing line is
    // no longer recognised as memory by compaction or by the next pack (FIX-04).
    const remaining = cap - systemCost;
    let formatted = remaining > 0 ? formatMemoryUserMessage(inner) : "";
    let budget = remaining;
    for (let i = 0; formatted && estimateTurnInjectTokens(formatted) > remaining; i++) {
      budget -= Math.max(1, estimateTurnInjectTokens(formatted) - remaining);
      const cut = budget > 0 && i < 8 ? truncateToTurnInjectTokens(inner, budget) : "";
      formatted = cut ? formatMemoryUserMessage(cut) : "";
    }
    if (formatted) {
      const block: ChatMessage = {
        role: "user",
        content: formatted,
      };
      let at = -1;
      for (let i = after.length - 1; i >= 0; i--) {
        if (after[i].role === "user" && !isMemoryUserMessage(systemText(after[i]))) {
          at = i;
          break;
        }
      }
      if (at < 0) after.push(block);
      else after.splice(at, 0, block);
    }
  }
  next.push(...after);
  return next;
}
