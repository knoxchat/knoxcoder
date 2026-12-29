/**
 * Cache-stable memory layout (docs/mem-impl.md, FIX-10; KMS Part VII).
 *
 * A turn's recalled notes go out as one quoted `[memory]` block right before
 * that turn's user message. The block was not part of the stored history, so
 * on the next turn it was gone from where it had been: the prompt changed in
 * the middle of the conversation on every turn, and a provider that caches by
 * prefix could reuse the system prompt and nothing after it.
 *
 * Here each block is remembered with the user message it preceded and put
 * back before that message on later requests. The conversation up to the
 * last turn is then byte-identical to what was sent before, and its cached
 * prefix is reused.
 *
 * Bounded: at most `MEMORY_BLOCKS_KEPT_MAX` blocks per conversation. When the
 * limit is passed the older half is dropped at once (one cache miss), not one
 * block per turn (a miss on every turn). Process-local: after a restart the
 * first request of a conversation is sent without its old blocks.
 */
import { createHash } from "node:crypto";

import type { ChatMessage } from "..";
import { isMemoryUserMessage } from "./memory/brain/injectFormat";

export const MEMORY_BLOCKS_KEPT_MAX = 16;
const MEMORY_BLOCKS_KEPT_AFTER_TRIM = 8;
const SESSIONS_MAX = 32;

const bySession = new Map<string, Map<string, string>>();

function textOf(message: ChatMessage): string {
  const content = (message as { content?: unknown }).content;
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    return content.map((part) => (part && typeof part === "object" && "text" in part ? String((part as { text?: unknown }).text ?? "") : "")).join("\n");
  }
  return "";
}

function isMemoryMessage(message: ChatMessage): boolean {
  return message.role === "user" && isMemoryUserMessage(textOf(message));
}

/** The user message's text and which occurrence of that text it is, hashed. */
function anchorKey(text: string, occurrence: number): string {
  return `${createHash("sha1").update(text).digest("hex")}:${occurrence}`;
}

/**
 * Remember this request's memory block and put earlier turns' blocks back
 * where they were. Returns a new array; the input is not changed.
 */
export function stabilizeMemoryBlocks(sessionId: string | undefined, messages: ChatMessage[]): ChatMessage[] {
  const sid = sessionId?.trim();
  if (!sid) return messages;

  let blocks = bySession.get(sid);
  const seenTexts = new Map<string, number>();
  const anchors: Array<string | null> = messages.map((message) => {
    if (message.role !== "user" || isMemoryMessage(message)) return null;
    const text = textOf(message);
    const n = seenTexts.get(text) ?? 0;
    seenTexts.set(text, n + 1);
    return anchorKey(text, n);
  });

  // Remember every block that is in the request, by the user message after it.
  for (let i = 0; i + 1 < messages.length; i++) {
    const anchor = anchors[i + 1];
    if (!anchor || !isMemoryMessage(messages[i])) continue;
    if (!blocks) {
      blocks = new Map();
      bySession.set(sid, blocks);
      while (bySession.size > SESSIONS_MAX) {
        const oldest = bySession.keys().next().value;
        if (oldest === undefined) break;
        bySession.delete(oldest);
      }
    }
    blocks.delete(anchor);
    blocks.set(anchor, textOf(messages[i]));
  }
  if (!blocks || blocks.size === 0) return messages;

  if (blocks.size > MEMORY_BLOCKS_KEPT_MAX) {
    const drop = blocks.size - MEMORY_BLOCKS_KEPT_AFTER_TRIM;
    let dropped = 0;
    for (const key of [...blocks.keys()]) {
      if (dropped >= drop) break;
      blocks.delete(key);
      dropped++;
    }
  }

  const out: ChatMessage[] = [];
  for (let i = 0; i < messages.length; i++) {
    const anchor = anchors[i];
    const stored = anchor ? blocks.get(anchor) : undefined;
    const hasBlock = i > 0 && isMemoryMessage(messages[i - 1]);
    if (stored && !hasBlock) {
      out.push({ role: "user", content: stored });
    }
    out.push(messages[i]);
  }
  return out;
}

/** A conversation that was compacted or deleted starts over. */
export function forgetMemoryBlocks(sessionId: string | undefined): void {
  const sid = sessionId?.trim();
  if (sid) bySession.delete(sid);
}

export function resetMemoryBlockHistoryForTests(): void {
  bySession.clear();
}
