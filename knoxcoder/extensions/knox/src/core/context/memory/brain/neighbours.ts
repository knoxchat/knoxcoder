/**
 * Adjacent turns (docs/mem-impl.md, NEW-08; KMS Part V, stage 4).
 *
 * A recalled turn is one side of an exchange. "Why does the importer skip
 * blank rows?" is found by its words, and the answer is the assistant's next
 * turn, which may share none of them. The turn before and the turn after a
 * recalled turn come with it, shortened, as context of that turn: they are
 * not cited on their own and not scored.
 *
 * Bounds: the best NEIGHBOUR_HITS recalled turns get neighbours, one before
 * and one after, NEIGHBOUR_SNIPPET_CHARS each. A neighbour is a user or
 * assistant turn of the same conversation, not erased, within
 * NEIGHBOUR_ID_SPAN rows (tool events sit between turns), and not itself
 * recalled in this prompt.
 */
import type { DatabaseConnection } from "../../../util/refreshIndex.js";

export const NEIGHBOUR_HITS = 3;
export const NEIGHBOUR_SNIPPET_CHARS = 240;
export const NEIGHBOUR_ID_SPAN = 40;

export interface TurnNeighbours {
  before?: { id: number; role: string; content: string };
  after?: { id: number; role: string; content: string };
}

export function neighbourSnippet(content: string): string {
  const flat = String(content ?? "").replace(/\s+/g, " ").trim();
  return flat.length > NEIGHBOUR_SNIPPET_CHARS ? `${flat.slice(0, NEIGHBOUR_SNIPPET_CHARS - 1)}…` : flat;
}

/** Neighbours of each turn in `hits` (best first); only the first NEIGHBOUR_HITS get any. */
export async function turnNeighbours(
  db: DatabaseConnection,
  hits: ReadonlyArray<{ id: number; session_id: string }>,
): Promise<Map<number, TurnNeighbours>> {
  const out = new Map<number, TurnNeighbours>();
  const recalled = new Set(hits.map((h) => h.id));
  const used = new Set<number>();
  for (const hit of hits.slice(0, NEIGHBOUR_HITS)) {
    const pick = async (direction: "before" | "after") => {
      const row = (await db.get(
        `SELECT id, role, content FROM brain_episodic
          WHERE session_id = ? AND tombstoned_at IS NULL
            AND role IN ('user', 'assistant')
            AND id ${direction === "before" ? "<" : ">"} ? AND id ${direction === "before" ? ">=" : "<="} ?
          ORDER BY id ${direction === "before" ? "DESC" : "ASC"} LIMIT 1`,
        [hit.session_id, hit.id, direction === "before" ? hit.id - NEIGHBOUR_ID_SPAN : hit.id + NEIGHBOUR_ID_SPAN],
      )) as { id: number; role: string; content: string } | undefined;
      if (!row || recalled.has(row.id) || used.has(row.id) || !String(row.content ?? "").trim()) return undefined;
      used.add(row.id);
      return { id: Number(row.id), role: String(row.role), content: String(row.content) };
    };
    try {
      const before = await pick("before");
      const after = await pick("after");
      if (before || after) out.set(hit.id, { before, after });
    } catch {
      // Neighbours are an addition; the recalled turn stands without them.
    }
  }
  return out;
}

/** The lines added under a recalled turn. */
export function neighbourLines(n: TurnNeighbours | undefined): string {
  if (!n) return "";
  const lines: string[] = [];
  if (n.before) lines.push(`  (turn before, ${n.before.role}) ${neighbourSnippet(n.before.content)}`);
  if (n.after) lines.push(`  (turn after, ${n.after.role}) ${neighbourSnippet(n.after.content)}`);
  return lines.length ? `\n${lines.join("\n")}` : "";
}
