/**
 * Backfill of `lex_extra` (FIX-27) for rows written before the column
 * existed. Each UPDATE re-indexes its row through the FTS triggers. Runs in
 * small batches (at start and in every sleep cycle) until no row is NULL, so
 * a large store is never rewritten in one go.
 */
import type { DatabaseConnection } from "../../../../util/refreshIndex.js";
import { identifierPartsText } from "../identTerms.js";

export const LEX_BACKFILL_BATCH = 2000;

export async function backfillLexExtra(
  db: DatabaseConnection,
  limit: number = LEX_BACKFILL_BATCH,
): Promise<{ semantic: number; episodic: number; remaining: boolean }> {
  let semantic = 0;
  let episodic = 0;
  const half = Math.max(1, Math.floor(limit / 2));
  try {
    const rows = (await db.all(
      `SELECT id, title, content, keywords FROM brain_semantic
        WHERE lex_extra IS NULL AND tombstoned_at IS NULL LIMIT ?`,
      [half],
    )) as Array<{ id: number; title: string | null; content: string | null; keywords: string | null }>;
    for (const row of rows) {
      await db.run("UPDATE brain_semantic SET lex_extra = ? WHERE id = ?", [
        identifierPartsText(row.title, row.content, row.keywords),
        row.id,
      ]);
      semantic++;
    }
    const turns = (await db.all(
      `SELECT id, content FROM brain_episodic
        WHERE lex_extra IS NULL AND tombstoned_at IS NULL LIMIT ?`,
      [limit - semantic],
    )) as Array<{ id: number; content: string | null }>;
    for (const row of turns) {
      await db.run("UPDATE brain_episodic SET lex_extra = ? WHERE id = ?", [
        identifierPartsText(row.content),
        row.id,
      ]);
      episodic++;
    }
  } catch {
    return { semantic, episodic, remaining: false };
  }
  return { semantic, episodic, remaining: semantic + episodic >= limit };
}
