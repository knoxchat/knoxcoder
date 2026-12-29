/**
 * Derived memories (docs/mem-impl.md, NEW-02; KMS Part II, "Derived
 * memories").
 *
 * A memory extracted from a conversation records what it was derived from:
 * the turns of the exchange, and the memories that were in the prompt.
 *
 *   trust     a derived memory takes the lowest trust among its sources, so
 *             content cannot gain trust by passing through the model: a note
 *             extracted from a reply that read an `external` memory is
 *             `external`, not `assistant`.
 *   erasure   forgetting a source forgets what was derived from it,
 *             transitively, so a fact does not survive its own erasure as a
 *             restatement.
 *
 * A fact can be derived more than once (said again in another conversation).
 * Each derivation is its own group of sources. The fact is forgotten when
 * every derivation has lost a source: while one stands, the fact is still
 * independently supported. A memory with no derivation on record (stored by
 * the user, imported) is never forgotten this way.
 *
 * Not a forget: a TTL expiry is retention, and deleting a conversation keeps
 * the long-term facts learned in it (see `deleteSession`). Only an explicit
 * forget and a privacy erase propagate.
 */
import type { DatabaseConnection } from "../../../../util/refreshIndex.js";
import { DEFAULT_TRUST, normalizeSrc, type MemorySrc } from "../provenance.js";

export interface SourceRef {
  type: "semantic" | "episodic";
  id: number;
}

/** Most sources recorded for one derivation. */
export const DERIVATION_SOURCES_MAX = 24;

export async function ensureDerivationTable(db: DatabaseConnection): Promise<void> {
  await db.exec(`
    CREATE TABLE IF NOT EXISTS brain_memory_sources (
      memory_id INTEGER NOT NULL,
      derivation INTEGER NOT NULL,
      source_type TEXT NOT NULL,
      source_id INTEGER NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      PRIMARY KEY (memory_id, derivation, source_type, source_id)
    )
  `);
  await db.exec("CREATE INDEX IF NOT EXISTS idx_memory_sources_source ON brain_memory_sources(source_type, source_id)");
}

function clean(sources: readonly SourceRef[] | undefined, self?: number): SourceRef[] {
  const seen = new Set<string>();
  const out: SourceRef[] = [];
  for (const source of sources ?? []) {
    const id = Math.trunc(Number(source?.id));
    const type = source?.type === "semantic" ? "semantic" : source?.type === "episodic" ? "episodic" : null;
    if (!type || !(id > 0)) continue;
    if (type === "semantic" && id === self) continue;
    const key = `${type}:${id}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({ type, id });
    if (out.length >= DERIVATION_SOURCES_MAX) break;
  }
  return out;
}

/** The least trusted provenance among the writer and the sources. */
export async function lowestTrust(
  db: DatabaseConnection,
  writer: MemorySrc,
  sources: readonly SourceRef[] | undefined,
): Promise<MemorySrc> {
  let lowest = writer;
  for (const kind of ["semantic", "episodic"] as const) {
    const ids = clean(sources).filter((s) => s.type === kind).map((s) => s.id);
    if (ids.length === 0) continue;
    const table = kind === "semantic" ? "brain_semantic" : "brain_episodic";
    const rows = (await db.all(
      `SELECT src FROM ${table} WHERE id IN (${ids.map(() => "?").join(",")})`,
      ids,
    )) as Array<{ src: string | null }>;
    for (const row of rows) {
      const src = normalizeSrc(row.src as MemorySrc | null);
      if (DEFAULT_TRUST[src] < DEFAULT_TRUST[lowest]) lowest = src;
    }
  }
  return lowest;
}

/** Record one derivation of `memoryId`. Returns its number, or 0 when there was nothing to record. */
export async function addDerivation(
  db: DatabaseConnection,
  memoryId: number,
  sources: readonly SourceRef[] | undefined,
): Promise<number> {
  const refs = clean(sources, memoryId);
  if (!(memoryId > 0) || refs.length === 0) return 0;
  const row = (await db.get("SELECT COALESCE(MAX(derivation), 0) AS n FROM brain_memory_sources WHERE memory_id = ?", [
    memoryId,
  ])) as { n: number };
  const derivation = Number(row?.n ?? 0) + 1;
  for (const ref of refs) {
    await db.run(
      "INSERT OR IGNORE INTO brain_memory_sources (memory_id, derivation, source_type, source_id) VALUES (?, ?, ?, ?)",
      [memoryId, derivation, ref.type, ref.id],
    );
  }
  return derivation;
}

/**
 * The sources `ids` were just forgotten. Every derivation that used one of
 * them is void. Returns the memories that have no derivation left.
 */
export async function memoriesLeftWithoutSource(
  db: DatabaseConnection,
  kind: "semantic" | "episodic",
  ids: readonly number[],
): Promise<number[]> {
  const orphans = new Set<number>();
  try {
    for (let i = 0; i < ids.length; i += 400) {
      const chunk = ids.slice(i, i + 400);
      const marks = chunk.map(() => "?").join(",");
      const hit = (await db.all(
        `SELECT DISTINCT memory_id, derivation FROM brain_memory_sources
          WHERE source_type = ? AND source_id IN (${marks})`,
        [kind, ...chunk],
      )) as Array<{ memory_id: number; derivation: number }>;
      for (const row of hit) {
        await db.run("DELETE FROM brain_memory_sources WHERE memory_id = ? AND derivation = ?", [
          row.memory_id,
          row.derivation,
        ]);
        const left = (await db.get("SELECT COUNT(*) AS n FROM brain_memory_sources WHERE memory_id = ?", [
          row.memory_id,
        ])) as { n: number };
        if (Number(left?.n ?? 0) === 0) orphans.add(Number(row.memory_id));
        else orphans.delete(Number(row.memory_id));
      }
    }
  } catch {
    return [];
  }
  return [...orphans];
}

/** A forgotten memory's own derivations are no longer needed. */
export async function dropDerivations(db: DatabaseConnection, memoryIds: readonly number[]): Promise<void> {
  for (let i = 0; i < memoryIds.length; i += 400) {
    const chunk = memoryIds.slice(i, i + 400);
    try {
      await db.run(`DELETE FROM brain_memory_sources WHERE memory_id IN (${chunk.map(() => "?").join(",")})`, chunk);
    } catch {
      // A store without the table has none.
    }
  }
}
