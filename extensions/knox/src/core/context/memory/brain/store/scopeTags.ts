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

/**
 * Live semantic rows tagged with any of `scopes`, newest first. Live = not
 * tombstoned, not archived away, not expired, still valid.
 */
export async function liveSemanticIdsWithScopes(scopes: readonly string[], limit = 10): Promise<number[]> {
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
      ORDER BY s.created_at DESC, s.id DESC
      LIMIT ?`,
    [...tags, Math.max(1, Math.min(limit, 100))],
  )) as Array<{ id: number }>;
  return rows.map((r) => Number(r.id));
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
