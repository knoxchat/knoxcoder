/**
 * ORG-080 — memory scopes as provenance tags (no new store).
 *
 * A memory can carry scope tags in the existing `brain_tags` table, in the
 * `scope:` namespace so they never collide with user tags:
 *
 *   scope:project · scope:team:<id> · scope:role:<id> · scope:file:<path> · scope:ticket:<id>
 *
 * Retrieval stays lexical (fusion as today); a scoped recall only ranks hits
 * that carry one of the asked scopes ahead of the rest, and may add a few
 * live rows tagged with a *strong* scope (a ticket or a file) that the
 * query words missed. Tags of an erased memory are dropped with it
 * (MEM-73), and `checkErasure` reports any that survive.
 */

import { get } from "./connection.js";
import { scopeKeyForSession } from "../reconcile.js";
import { forBindChunks, sqlPlaceholders } from "./sqlChunks.js";
import type { MemoryLeafKind } from "./tombstone.js";

export const MEMORY_SCOPE_KINDS = ["project", "team", "role", "file", "ticket"] as const;
export type MemoryScopeKind = (typeof MEMORY_SCOPE_KINDS)[number];

const SCOPE_PREFIX = "scope:";
const SLUG_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/;
const TICKET_RE = /^kx-[1-9]\d{0,8}$/;

/**
 * Canonical tag for a scope (`team:web` → `scope:team:web`), or undefined
 * when it is not a valid scope. Paths must be workspace-relative, without
 * `..`; everything is lowercased (`brain_tags` stores lowercase).
 */
export function normalizeMemoryScope(scope: string): string | undefined {
  const raw = scope.trim().replace(/^scope:/i, "");
  if (raw.toLowerCase() === "project") {
    return `${SCOPE_PREFIX}project`;
  }
  const i = raw.indexOf(":");
  if (i <= 0) {
    return undefined;
  }
  const kind = raw.slice(0, i).toLowerCase();
  const value = raw.slice(i + 1).trim().toLowerCase();
  switch (kind) {
    case "team":
    case "role":
      return SLUG_RE.test(value) ? `${SCOPE_PREFIX}${kind}:${value}` : undefined;
    case "ticket":
      return TICKET_RE.test(value) ? `${SCOPE_PREFIX}ticket:${value}` : undefined;
    case "file": {
      const p = value.replace(/^\.\//, "");
      const bad =
        !p ||
        p.length > 400 ||
        p.startsWith("/") ||
        p.startsWith("~") ||
        /^[a-z]:/.test(p) ||
        p.includes("\\") ||
        p.includes("\0") ||
        p.split("/").includes("..");
      return bad ? undefined : `${SCOPE_PREFIX}file:${p}`;
    }
    default:
      return undefined;
  }
}

/** Valid, canonical, de-duplicated tags (at most 32). */
export function normalizeMemoryScopes(scopes: readonly string[] | undefined): string[] {
  const out = new Set<string>();
  for (const s of scopes ?? []) {
    const tag = normalizeMemoryScope(s);
    if (tag) {
      out.add(tag);
    }
    if (out.size >= 32) {
      break;
    }
  }
  return [...out];
}

/** Ticket and file scopes are specific enough to pull a memory in without a lexical hit. */
export function isStrongScope(tag: string): boolean {
  return tag.startsWith(`${SCOPE_PREFIX}ticket:`) || tag.startsWith(`${SCOPE_PREFIX}file:`);
}

export async function addMemoryScopes(kind: MemoryLeafKind, id: number, scopes: readonly string[]): Promise<number> {
  const tags = normalizeMemoryScopes(scopes);
  if (!tags.length || !Number.isInteger(id) || id <= 0) {
    return 0;
  }
  const db = await get();
  let added = 0;
  for (const tag of tags) {
    const r = await db.run(`INSERT OR IGNORE INTO brain_tags (memory_type, memory_id, tag) VALUES (?, ?, ?)`, [kind, id, tag]);
    added += r.changes ?? 0;
  }
  return added;
}

/** Scope tags per memory id. */
export async function memoryScopesOf(kind: MemoryLeafKind, ids: readonly number[]): Promise<Map<number, string[]>> {
  const out = new Map<number, string[]>();
  const unique = [...new Set(ids.filter((id) => Number.isInteger(id) && id > 0))];
  if (!unique.length) {
    return out;
  }
  const db = await get();
  await forBindChunks(unique, 1, async (chunk) => {
    const rows = (await db.all(
      `SELECT memory_id, tag FROM brain_tags
        WHERE memory_type = ? AND memory_id IN (${sqlPlaceholders(chunk.length)}) AND tag LIKE 'scope:%'`,
      [kind, ...chunk],
    )) as Array<{ memory_id: number; tag: string }>;
    for (const r of rows) {
      const id = Number(r.memory_id);
      out.set(id, [...(out.get(id) ?? []), r.tag]);
    }
  });
  return out;
}

/** Owning project (`scope_key`) per memory id; '' = none recorded. */
export async function memoryScopeKeys(ids: readonly number[]): Promise<Map<number, string>> {
  const out = new Map<number, string>();
  const unique = [...new Set(ids.filter((id) => Number.isInteger(id) && id > 0))];
  const db = await get();
  await forBindChunks(unique, 0, async (chunk) => {
    const rows = (await db.all(`SELECT id, scope_key FROM brain_semantic WHERE id IN (${sqlPlaceholders(chunk.length)})`, [...chunk])) as Array<{
      id: number;
      scope_key: string | null;
    }>;
    for (const r of rows) {
      out.set(Number(r.id), r.scope_key ?? "");
    }
  });
  return out;
}

/**
 * Live semantic rows tagged with any of `scopes`, newest first. Live = not
 * tombstoned, not archived away, not expired, still valid. `projectKey` keeps
 * out rows another project owns (ORG-182).
 */
export async function liveSemanticIdsWithScopes(scopes: readonly string[], limit = 10, projectKey = ""): Promise<number[]> {
  const tags = normalizeMemoryScopes(scopes);
  if (!tags.length) {
    return [];
  }
  const db = await get();
  const rows = (await db.all(
    `SELECT DISTINCT s.id AS id, s.created_at AS created_at FROM brain_tags t
       JOIN brain_semantic s ON s.id = t.memory_id
      WHERE t.memory_type = 'semantic' AND t.tag IN (${sqlPlaceholders(tags.length)})
        AND s.tombstoned_at IS NULL
        AND (s.expires_at IS NULL OR s.expires_at > datetime('now'))
        AND (s.valid_to IS NULL OR s.valid_to > datetime('now'))
        ${projectKey ? "AND (s.scope_key IS NULL OR s.scope_key = '' OR s.scope_key = ?)" : ""}
      ORDER BY s.created_at DESC, s.id DESC
      LIMIT ?`,
    [...tags, ...(projectKey ? [projectKey] : []), Math.max(1, Math.min(limit, 100))],
  )) as Array<{ id: number }>;
  return rows.map((r) => Number(r.id));
}

/**
 * ORG-182: give rows stored without a session to `sessionId`'s project. Only
 * rows that still have no session and still carry the named scope tag are
 * touched, so an id reused after a wipe is never taken. A row whose fact the
 * project already holds stays where it is.
 */
export async function adoptScopedMemories(sessionId: string, rows: readonly { id: number; scope: string }[]): Promise<number> {
  const db = await get();
  const scopeKey = await scopeKeyForSession(db, sessionId);
  if (!scopeKey) {
    return 0;
  }
  let adopted = 0;
  for (const row of rows) {
    const tag = normalizeMemoryScope(row.scope);
    if (!tag || !Number.isInteger(row.id) || row.id <= 0) {
      continue;
    }
    try {
      const r = await db.run(
        `UPDATE brain_semantic SET source_session_id = ?, scope_key = ?
          WHERE id = ? AND (source_session_id IS NULL OR source_session_id = '') AND tombstoned_at IS NULL
            AND EXISTS (SELECT 1 FROM brain_tags t WHERE t.memory_type = 'semantic' AND t.memory_id = brain_semantic.id AND t.tag = ?)`,
        [sessionId, scopeKey, row.id, tag],
      );
      adopted += r.changes ?? 0;
    } catch {
      // The project already holds this fact (unique scope + content hash).
    }
  }
  return adopted;
}

/** MEM-73: an erased memory keeps no tags. Returns rows removed. */
export async function dropMemoryTags(kind: MemoryLeafKind, ids: readonly number[]): Promise<number> {
  const unique = [...new Set(ids.filter((id) => Number.isInteger(id) && id > 0))];
  if (!unique.length) {
    return 0;
  }
  const db = await get();
  let removed = 0;
  await forBindChunks(unique, 1, async (chunk) => {
    const r = await db.run(
      `DELETE FROM brain_tags WHERE memory_type = ? AND memory_id IN (${sqlPlaceholders(chunk.length)})`,
      [kind, ...chunk],
    );
    removed += r.changes ?? 0;
  });
  return removed;
}
