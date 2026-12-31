/** Session rows and per-tier token estimates. */

import type {
  BrainSession
} from "../types.js";
import { get } from "./connection.js";
import { rowToSession } from "./mappers.js";
import { ensureSessionSummaryNode } from "./summaryTree.js";

// ── Session Operations ─────────────────────────────────────────────────────

export async function createSession(id: string, title: string, workspaceDir: string): Promise<void> {
  const db = await get();
  // NEW-24: the folder's own id, or the id of the project its repository already is.
  const { resolveProjectId } = await import("../projectIdentity.js");
  const projectId = await resolveProjectId(db, workspaceDir);
  // FIX-18: an upsert, not INSERT OR REPLACE. REPLACE deletes the existing
  // row first, and that delete cascades to every turn of the session: a
  // session row created by the first message (when tracking was slow) took
  // that message with it.
  await db.run(
    `INSERT INTO brain_sessions (id, title, workspace_directory, project_id, updated_at)
     VALUES (?, ?, ?, ?, datetime('now'))
     ON CONFLICT(id) DO UPDATE SET
       title = excluded.title,
       workspace_directory = CASE WHEN COALESCE(brain_sessions.workspace_directory, '') = '' THEN excluded.workspace_directory ELSE brain_sessions.workspace_directory END,
       project_id = CASE WHEN COALESCE(brain_sessions.project_id, '') = '' THEN excluded.project_id ELSE brain_sessions.project_id END,
       updated_at = datetime('now')`,
    [id, title, workspaceDir, projectId],
  );
}

/** Backfill project_id and workspace_directory when a session is re-tracked (IMP-25). */
export async function ensureSessionProjectId(sessionId: string, workspaceDir: string): Promise<void> {
  if (!workspaceDir) return;
  const db = await get();
  // NEW-24: the folder's own id, or the id of the project its repository already is.
  const { resolveProjectId } = await import("../projectIdentity.js");
  const projectId = await resolveProjectId(db, workspaceDir);
  await db.run(
    `UPDATE brain_sessions
     SET workspace_directory = CASE WHEN workspace_directory = '' OR workspace_directory IS NULL THEN ? ELSE workspace_directory END,
         project_id = CASE WHEN project_id = '' OR project_id IS NULL THEN ? ELSE project_id END,
         updated_at = datetime('now')
     WHERE id = ?`,
    [workspaceDir, projectId, sessionId],
  );
}

export async function listSessionIdsByProject(projectId: string): Promise<string[]> {
  const db = await get();
  const rows = await db.all(
    "SELECT id FROM brain_sessions WHERE project_id = ?",
    [projectId],
  );
  return rows.map((r: any) => r.id as string);
}

/**
 * Estimate token counts per memory tier. Tombstoned rows are not addressable.
 */
export async function getTierTokenCounts(): Promise<Record<string, number>> {
  const db = await get();
  const tiers = ["active", "hot", "warm", "cold", "frozen"];
  const counts: Record<string, number> = Object.fromEntries(tiers.map((t) => [t, 0]));

  const semRows = await db.all(`
    SELECT tier,
      SUM(CAST((LENGTH(title) + LENGTH(content) + LENGTH(keywords)) / 4 AS INTEGER)) AS tokens
    FROM brain_semantic
    WHERE tombstoned_at IS NULL OR tombstoned_at = ''
    GROUP BY tier
  `);
  for (const r of semRows) {
    const tier = (r as any).tier;
    if (counts[tier] !== undefined) {
      counts[tier] += (r as any).tokens ?? 0;
    }
  }

  const epRows = await db.all(`
    SELECT tier,
      SUM(CASE WHEN token_count > 0 THEN token_count
           ELSE CAST(LENGTH(content) / 4 AS INTEGER) END) AS tokens
    FROM brain_episodic
    WHERE tombstoned_at IS NULL OR tombstoned_at = ''
    GROUP BY tier
  `);
  for (const r of epRows) {
    const tier = (r as any).tier;
    if (counts[tier] !== undefined) {
      counts[tier] += (r as any).tokens ?? 0;
    }
  }

  return counts;
}

export async function updateSession(id: string, updates: Partial<Pick<BrainSession, "title" | "summary" | "is_active" | "message_count">>): Promise<void> {
  const db = await get();
  const sets: string[] = ["updated_at = datetime('now')"];
  const params: any[] = [];

  if (updates.title !== undefined) { sets.push("title = ?"); params.push(updates.title); }
  if (updates.summary !== undefined) { sets.push("summary = ?"); params.push(updates.summary); }
  if (updates.is_active !== undefined) { sets.push("is_active = ?"); params.push(updates.is_active ? 1 : 0); }
  if (updates.message_count !== undefined) { sets.push("message_count = ?"); params.push(updates.message_count); }

  params.push(id);
  await db.run(`UPDATE brain_sessions SET ${sets.join(", ")} WHERE id = ?`, params);

  if (updates.summary) {
    try {
      const nodeId = await ensureSessionSummaryNode(id, updates.summary);
      if (nodeId > 0) {
        await db.run("UPDATE brain_sessions SET summary_node_id = ? WHERE id = ?", [nodeId, id]);
      }
    } catch {
      // Pointer write is best-effort; the summary string already landed.
    }
  }
}

export async function getSession(id: string): Promise<BrainSession | null> {
  const db = await get();
  const row = await db.get("SELECT * FROM brain_sessions WHERE id = ?", [id]);
  return row ? rowToSession(row) : null;
}

export async function listSessions(limit = 50, workspaceDir?: string): Promise<BrainSession[]> {
  const db = await get();
  let sql = "SELECT * FROM brain_sessions";
  const params: any[] = [];

  if (workspaceDir) {
    sql += " WHERE workspace_directory = ?";
    params.push(workspaceDir);
  }

  sql += " ORDER BY updated_at DESC LIMIT ?";
  params.push(limit);

  const rows = await db.all(sql, params);
  return rows.map(rowToSession);
}

/**
 * Delete a conversation. Its turns are erased the way `forget` erases them
 * (FIX-15): content blanked, postings and graph evidence dropped, one audit
 * entry without content. The row delete used to cascade the turns away with
 * no tombstone and leave their previews in the summary tree.
 *
 * Long-term facts learned in the conversation stay; they keep their project
 * through `scope_key` (see `appendRelevanceScope`).
 */
export async function deleteSession(id: string): Promise<boolean> {
  const db = await get();
  const exists = await db.get("SELECT id, summary_node_id FROM brain_sessions WHERE id = ?", [id]) as
    | { id: string; summary_node_id: number | null }
    | undefined;
  if (!exists) return false;

  // The session's summary tree goes first, so erasing the turns does not
  // regenerate ancestors that are about to be deleted.
  if (exists.summary_node_id != null) {
    try {
      await db.run(
        `WITH RECURSIVE sub(id) AS (
           SELECT ? UNION ALL
           SELECT c.id FROM brain_summary_tree c JOIN sub ON c.parent_id = sub.id
         )
         DELETE FROM brain_summary_tree WHERE id IN (SELECT id FROM sub)`,
        [exists.summary_node_id],
      );
    } catch {
      // A store without the tree table has nothing to drop.
    }
  }

  const turns = (await db.all(
    "SELECT id FROM brain_episodic WHERE session_id = ? AND tombstoned_at IS NULL",
    [id],
  )) as Array<{ id: number }>;
  let erased = 0;
  if (turns.length > 0) {
    const { eraseMemories } = await import("./erasure.js");
    const ids = turns.map((t) => Number(t.id));
    for (let i = 0; i < ids.length; i += 200) {
      erased += await eraseMemories("episodic", ids.slice(i, i + 200), "session deleted", {
        via: "session_delete",
        auditEach: false,
      });
    }
  }

  await (await import("../turnVoid.js")).dropTurnVoids(db, id);
  const result = await db.run("DELETE FROM brain_sessions WHERE id = ?", [id]);
  const { auditLog } = await import("./runtime.js");
  await auditLog("session:deleted", "session", 0, { turns_erased: erased }).catch(() => undefined);
  return (result.changes ?? 0) > 0;
}
