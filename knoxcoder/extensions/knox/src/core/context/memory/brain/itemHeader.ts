/**
 * Item headers (docs/mem-impl.md, NEW-14; KMS Part VI, note 45).
 *
 * An injected memory read "[fact] Title: text" and nothing else. The model
 * could not tell what the user stated from what an assistant inferred, a
 * fact dated from last March from one written today, or that two items are
 * values of the same thing. Each long-term memory now ends with the facts
 * that say so, and only those that are informative:
 *
 *   stated by the user        the user's own words outrank an inference
 *   since 2026-03-01          only when the fact began before it was recorded
 *   about project/indent      its slot: two items with one slot are rivals,
 *                             and the later one holds
 *
 * Nothing is added for an assistant-written, undated, slotless memory, so
 * most entries are unchanged. The text is fixed for a memory until it is
 * edited, which keeps the prompt prefix cacheable.
 */
import type { SemanticMemory } from "./types.js";

/** A fact "began before it was recorded" when the two are at least this far apart. */
const STATED_START_MIN_MS = 24 * 60 * 60 * 1000;

function ms(value: unknown): number {
  if (!value) return NaN;
  const text = String(value);
  return Date.parse(text.includes("T") ? text : `${text.replace(" ", "T")}Z`);
}

export function itemHeader(mem: Pick<SemanticMemory, "src" | "valid_from" | "recorded_at" | "created_at" | "slot_key">): string {
  const parts: string[] = [];
  if (String(mem.src ?? "") === "user") parts.push("stated by the user");
  const from = ms(mem.valid_from);
  const recorded = ms(mem.recorded_at ?? mem.created_at);
  if (Number.isFinite(from) && Number.isFinite(recorded) && recorded - from >= STATED_START_MIN_MS) {
    parts.push(`since ${new Date(from).toISOString().slice(0, 10)}`);
  }
  const slot = String(mem.slot_key ?? "").trim();
  if (slot) parts.push(`about ${slot}`);
  return parts.length ? ` (${parts.join("; ")})` : "";
}
