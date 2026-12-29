/**
 * Answers the user threw away (docs/mem-impl.md, NEW-18; KMS Part VII, note 48).
 *
 * A memory cited in an answer is credited as helpful when the user's next
 * message does not object. Two things the user does say more than silence,
 * and neither is a message:
 *
 *   checkpoint restore   the files the turn changed were put back
 *   the same message     sent again unchanged: the answer was regenerated
 *
 * Either means the answer was not accepted. It does not mean a memory was
 * wrong (the model may have misused a correct one), so the turn is voided:
 * its cited memories get no credit from the next message, and no penalty.
 * A correction in words still counts against them as before.
 *
 * Ids only are stored, and they go when the conversation is deleted.
 */
import type { DatabaseConnection } from "../../../util/refreshIndex.js";

export type VoidReason = "checkpoint_restore" | "regenerated";

export async function ensureTurnVoidTable(db: DatabaseConnection): Promise<void> {
  await db.exec(`
    CREATE TABLE IF NOT EXISTS brain_turn_voids (
      turn_id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL,
      reason TEXT NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP
    )
  `);
}

/** Void the latest attributed turn of a session. Returns its id, or null when there is none. */
export async function voidLatestTurn(
  db: DatabaseConnection,
  sessionId: string | null | undefined,
  reason: VoidReason,
): Promise<string | null> {
  const session = String(sessionId ?? "").trim();
  if (!session) return null;
  const latest = (await db.get(
    `SELECT turn_id FROM brain_attribution
      WHERE session_id = ? AND turn_id IS NOT NULL AND turn_id != ''
      ORDER BY datetime(created_at) DESC, id DESC LIMIT 1`,
    [session],
  )) as { turn_id?: string } | undefined;
  if (!latest?.turn_id) return null;
  await db.run("INSERT OR IGNORE INTO brain_turn_voids (turn_id, session_id, reason) VALUES (?, ?, ?)", [
    latest.turn_id,
    session,
    reason,
  ]);
  return latest.turn_id;
}

export async function turnVoidReason(db: DatabaseConnection, turnId: string): Promise<VoidReason | null> {
  try {
    const row = (await db.get("SELECT reason FROM brain_turn_voids WHERE turn_id = ?", [turnId])) as
      | { reason?: VoidReason }
      | undefined;
    return row?.reason ?? null;
  } catch {
    return null;
  }
}

function same(a: string, b: string): boolean {
  const norm = (s: string) => s.replace(/\s+/g, " ").trim();
  return norm(a).length >= 8 && norm(a) === norm(b);
}

/**
 * Was the user's newest message already their message before it? Attribution
 * runs after the answer, so the newest user turn on record is the message
 * that answer was for, and the one before it is the previous message.
 */
export async function isResend(db: DatabaseConnection, sessionId: string): Promise<boolean> {
  const rows = (await db.all(
    `SELECT content FROM brain_episodic
      WHERE session_id = ? AND role = 'user' AND tombstoned_at IS NULL
      ORDER BY id DESC LIMIT 2`,
    [sessionId],
  )) as Array<{ content: string }>;
  return rows.length === 2 && same(String(rows[0].content ?? ""), String(rows[1].content ?? ""));
}

export async function dropTurnVoids(db: DatabaseConnection, sessionId: string): Promise<void> {
  try {
    await db.run("DELETE FROM brain_turn_voids WHERE session_id = ?", [sessionId]);
  } catch {
    // A store without the table has none.
  }
}
