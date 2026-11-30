/**
 * ORG-184 / ORG-185 — what a Department landing does to the Brain, and what
 * undoing it takes back. Knowledge is corrected row by row with the validity
 * columns, never rolled back (`docs/org/memory-checkpoint.md`, section 4).
 *
 * Every statement here is limited to rows the Department's own session wrote
 * for a named ticket, so a user fact, another project's row, or an id reused
 * after a wipe is never touched.
 */

import { canSupersede, type MemorySrc } from "../provenance.js";
import { incrementRecipeUtilityCountsOn, incrementUtilityCountsOn, listAttributionsForTurnOn } from "./attribution.js";
import { get } from "./connection.js";
import { memoryScopesOf, normalizeMemoryScope } from "./scopeTags.js";

export interface ClosedRow {
  id: number;
  /** `closed_at` of the closure; a reopen must match it. */
  closedAt: string;
}

/**
 * Close (`valid_to`) rows filed from tickets whose landings are all undone.
 * A row that also carries a ticket outside `deadTickets` still stands on that
 * ticket and stays open. Rows already closed are left as they are.
 */
export async function closeOrgRows(input: { sessionId: string; ids: readonly number[]; deadTickets: readonly string[] }): Promise<ClosedRow[]> {
  const dead = new Set(input.deadTickets.map((t) => normalizeMemoryScope(`ticket:${t}`)).filter(Boolean));
  const tags = await memoryScopesOf("semantic", input.ids);
  const db = await get();
  const out: ClosedRow[] = [];
  for (const id of new Set(input.ids)) {
    const tickets = (tags.get(id) ?? []).filter((t) => t.startsWith("scope:ticket:"));
    if (!tickets.length || tickets.some((t) => !dead.has(t))) {
      continue;
    }
    const r = await db.run(
      `UPDATE brain_semantic SET valid_to = datetime('now'), closed_at = datetime('now')
        WHERE id = ? AND source_session_id = ? AND COALESCE(src, 'assistant') <> 'user'
          AND tombstoned_at IS NULL AND (valid_to IS NULL OR datetime(valid_to) > datetime('now'))`,
      [id, input.sessionId],
    );
    if (r.changes) {
      const row = (await db.get("SELECT closed_at FROM brain_semantic WHERE id = ?", [id])) as { closed_at: string };
      out.push({ id, closedAt: row.closed_at });
    }
  }
  return out;
}

/** Reopen exactly the closures in `rows`. One closed again since, superseded, or restated meanwhile stays closed. */
export async function reopenOrgRows(input: { sessionId: string; rows: readonly ClosedRow[] }): Promise<number[]> {
  const db = await get();
  const out: number[] = [];
  for (const row of input.rows) {
    try {
      const r = await db.run(
        `UPDATE brain_semantic SET valid_to = NULL, closed_at = NULL
          WHERE id = ? AND source_session_id = ? AND closed_at = ? AND tombstoned_at IS NULL
            AND id NOT IN (SELECT old_id FROM brain_memory_supersessions)`,
        [row.id, input.sessionId, row.closedAt],
      );
      if (r.changes) {
        out.push(row.id);
      }
    } catch {
      // The same fact was filed again while this one was closed (unique scope + content hash).
    }
  }
  return out;
}

/** Whether the Department's own row `newId` may replace its own row `oldId` (trust order, MEM-48). */
export async function canSupersedeOrgRow(input: { sessionId: string; oldId: number; newId: number }): Promise<boolean> {
  if (input.oldId === input.newId) {
    return false;
  }
  const db = await get();
  const rows = (await db.all(
    `SELECT id, src FROM brain_semantic WHERE id IN (?, ?) AND source_session_id = ? AND tombstoned_at IS NULL`,
    [input.oldId, input.newId, input.sessionId],
  )) as { id: number; src: string | null }[];
  const src = (id: number) => rows.find((r) => Number(r.id) === id)?.src as MemorySrc | null | undefined;
  return rows.length === 2 && src(input.oldId) !== "user" && canSupersede(src(input.newId), src(input.oldId));
}

/** Undo exactly one supersession of the Department's own row. */
export async function unsupersedeOrgRow(input: { sessionId: string; oldId: number; newId: number }): Promise<boolean> {
  const db = await get();
  const r = await db.run(
    `DELETE FROM brain_memory_supersessions WHERE old_id = ? AND new_id = ?
        AND EXISTS (SELECT 1 FROM brain_semantic s WHERE s.id = ? AND s.source_session_id = ?)`,
    [input.oldId, input.newId, input.oldId, input.sessionId],
  );
  if (!r.changes) {
    return false;
  }
  try {
    const u = await db.run(
      "UPDATE brain_semantic SET valid_to = NULL, closed_at = NULL WHERE id = ? AND source_session_id = ? AND tombstoned_at IS NULL",
      [input.oldId, input.sessionId],
    );
    return Boolean(u.changes);
  } catch {
    return false; // The same fact was filed again (unique scope + content hash).
  }
}

/** Titles of live rows, for a prompt that lists memories by id. */
export async function semanticTitles(ids: readonly number[]): Promise<Map<number, string>> {
  const out = new Map<number, string>();
  const db = await get();
  for (const id of new Set(ids)) {
    const row = (await db.get("SELECT title FROM brain_semantic WHERE id = ? AND tombstoned_at IS NULL", [id])) as { title: string } | undefined;
    if (row) {
      out.set(id, row.title);
    }
  }
  return out;
}

/**
 * Take back the helpful credit of one turn (its landing was reverted). The
 * rows go back to "cited, outcome unknown": a revert alone does not say the
 * memory was wrong. The FSRS strengthening is left; it decays on its own.
 */
export async function withdrawHelpfulCredit(turnId: string): Promise<number> {
  const db = await get();
  let withdrawn = 0;
  for (const row of await listAttributionsForTurnOn(db, turnId)) {
    if (row.helpful !== 1) {
      continue;
    }
    const r = await db.run("UPDATE brain_attribution SET helpful = NULL WHERE id = ? AND helpful = 1", [row.id]);
    if (!r.changes) {
      continue;
    }
    if (row.mem_type === "recipe") {
      await incrementRecipeUtilityCountsOn(db, row.mem_id, { helpful: -1 });
    } else if (row.mem_type === "semantic" || row.mem_type === "episodic") {
      await incrementUtilityCountsOn(db, row.mem_type, Number(row.mem_id), { helpful: -1 });
    }
    withdrawn++;
  }
  return withdrawn;
}

/** A checkpoint pointer leaf recorded with no chat open belongs to no project; give it to the Department's session. */
export async function adoptCheckpointLeaf(leafId: number, sessionId: string): Promise<void> {
  const db = await get();
  await db.run("UPDATE brain_episodic SET session_id = ? WHERE id = ? AND session_id LIKE 'checkpoint:%' AND tombstoned_at IS NULL", [sessionId, leafId]);
}
