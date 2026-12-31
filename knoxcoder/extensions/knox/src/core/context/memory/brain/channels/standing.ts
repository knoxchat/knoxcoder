/**
 * Standing context (docs/mem-impl.md, NEW-09; KMS Part V, "Standing Context").
 *
 * Every topical channel ranks by what a memory is about, and a memory no
 * channel returns scores 0. That is right for facts and wrong for a standing
 * preference: "answer in British English" or "strict TypeScript" applies to
 * questions that share no word with it, so it reached the prompt only by
 * accident.
 *
 * On a chat turn this channel returns the user's standing preferences,
 * ranked by Value(m, t) alone. It is the one deliberate exception to
 * relevance-dominance, so it is bounded on its own: at most STANDING_MAX
 * memories and STANDING_TOKENS tokens per call. Searches, tools and
 * benchmarks do not run it.
 *
 * What counts as standing:
 *   - a long-term `preference` written by the user or the assistant (a
 *     `tool` or `external` memory is never put into every prompt);
 *   - valid now, not archived, not superseded;
 *   - and not bound to another project: a preference whose slot is about
 *     "the project" (its package manager, its indent style) stands in the
 *     project it was stated in, not everywhere.
 *
 * A standing memory shapes an answer without being quoted, so an uncited
 * injection of it is not evidence against it (see attribution).
 */
import type { DatabaseConnection } from "../../../../util/refreshIndex.js";
import { memoryValueFromSource } from "../Value.js";
import { rowToSemantic } from "../store/mappers.js";
import { notSupersededSql, validAtSql } from "../store/validity.js";
import type { SemanticMemory } from "../types.js";

export const STANDING_MAX = 6;
export const STANDING_TOKENS = 300;
/** Rows read before ranking; a user has few standing preferences. */
const STANDING_SCAN = 200;

function tokens(mem: Pick<SemanticMemory, "title" | "content">): number {
  return Math.ceil(`${mem.title}: ${mem.content}`.length / 4) + 8;
}

/** The standing preferences for a call in `scopeKey`, in id order (a stable prefix). */
export async function standingPreferences(
  db: DatabaseConnection,
  scopeKey: string,
  nowMs: number = Date.now(),
): Promise<SemanticMemory[]> {
  let rows: any[] = [];
  try {
    rows = await db.all(
      `SELECT * FROM brain_semantic
        WHERE category = 'preference'
          AND tombstoned_at IS NULL AND archived_at IS NULL
          AND (expires_at IS NULL OR expires_at > datetime('now'))
          AND ${validAtSql()} AND ${notSupersededSql()}
          AND COALESCE(src, 'assistant') IN ('user', 'assistant')
          AND (slot_key IS NULL OR slot_key NOT LIKE 'project/%' OR COALESCE(scope_key, '') = ?)
        ORDER BY id DESC LIMIT ?`,
      [scopeKey ?? "", STANDING_SCAN],
    );
  } catch {
    return [];
  }
  const ranked = rows
    .map((row) => ({ mem: rowToSemantic(row), value: memoryValueFromSource(row, undefined, nowMs) }))
    .sort((a, b) => b.value - a.value || a.mem.id - b.mem.id);
  const kept: SemanticMemory[] = [];
  let used = 0;
  for (const { mem } of ranked) {
    if (kept.length >= STANDING_MAX) break;
    const cost = tokens(mem);
    // The cap is a prefix of the ranking: the first that does not fit ends it.
    if (used + cost > STANDING_TOKENS) break;
    kept.push(mem);
    used += cost;
  }
  return kept.sort((a, b) => a.id - b.id);
}
