/**
 * Whether `builtin_memory` should be sent to the model on every turn
 * (docs/mem-impl.md, FIX-09): Memory Brain is on and the store holds at
 * least one long-term memory. The answer is cached so it does not flip
 * within a conversation (a tool list that changes between turns defeats the
 * provider's prompt cache) and costs one indexed query a minute at most.
 */
import { isBrainEnabled } from "./store/dbSafety.js";

const TTL_MS = 60_000;
let cached: { at: number; active: boolean } | null = null;

export async function memoryToolActive(nowMs: number = Date.now()): Promise<boolean> {
  if (!isBrainEnabled()) return false;
  // Once on, it stays on for the process: memories are added far more often than all removed.
  if (cached?.active) return true;
  if (cached && nowMs - cached.at < TTL_MS) return cached.active;
  let active = false;
  try {
    const { BrainStore } = await import("./BrainStore.js");
    const db = await BrainStore.get();
    const row = await db.get(
      "SELECT 1 AS hit FROM brain_semantic WHERE tombstoned_at IS NULL AND valid_to IS NULL LIMIT 1",
    );
    active = Boolean(row);
  } catch {
    active = false;
  }
  cached = { at: nowMs, active };
  return active;
}

export function resetMemoryToolActiveForTests(): void {
  cached = null;
}
