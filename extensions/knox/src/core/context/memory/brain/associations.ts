/**
 * Learned associations (docs/mem-impl.md, NEW-12; KMS Part V, "Learned
 * associations").
 *
 * The index cannot connect "when did we last ship?" to a memory that says
 * "deployed with rollout_canary". Once such a question has been answered with
 * a citation of that memory, and the answer was accepted, the link is known:
 * the rarest words of the question are linked to the rarest words of the
 * cited memory that the question did not contain.
 *
 * At query time the strongest links of the question's words join the search
 * as extra terms, and in coverage a linked word stands in for its source
 * word. A link's weight is
 *
 *     0.4 · s / (s + 1)
 *
 * where s counts the helpful citations behind it, each halved every 30 days:
 * one citation gives 0.2, many approach 0.4. A link is used once s reaches
 * 0.5, so a single old citation does nothing. The weight orders links (the
 * strongest four join a query); the FTS index cannot weigh one OR term less
 * than another, so it is not applied to BM25 here as the server does.
 *
 * A link holds index terms only, and names the question turn and the cited
 * memory it came from, so erasing either removes it.
 */
import type { DatabaseConnection } from "../../../util/refreshIndex.js";
import { GENERIC_TERMS } from "./coverage.js";
import { contentWords } from "./RetrievalQuery.js";

/** Terms linked per side for one helpful citation. */
export const ASSOCIATION_TERMS_PER_SIDE = 4;
/** Linked terms added to one query. */
export const ASSOCIATION_QUERY_TERMS_MAX = 4;
/** The weight a link approaches with many citations. */
export const ASSOCIATION_WEIGHT_MAX = 0.4;
/** Decayed citations a link needs before it is used. */
export const ASSOCIATION_MIN_STRENGTH = 0.5;
export const ASSOCIATION_HALF_LIFE_DAYS = 30;
const LAST_ATTRIBUTION_KEY = "associations_last_attribution_id";

export async function ensureAssociationTable(db: DatabaseConnection): Promise<void> {
  await db.exec(`
    CREATE TABLE IF NOT EXISTS brain_term_links (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      q_term TEXT NOT NULL,
      m_term TEXT NOT NULL,
      mem_type TEXT NOT NULL,
      mem_id INTEGER NOT NULL,
      question_id INTEGER,
      attribution_id INTEGER NOT NULL,
      created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
      UNIQUE (attribution_id, q_term, m_term)
    )
  `);
  await db.exec("CREATE INDEX IF NOT EXISTS idx_term_links_q ON brain_term_links(q_term)");
  await db.exec("CREATE INDEX IF NOT EXISTS idx_term_links_mem ON brain_term_links(mem_type, mem_id)");
}

function linkable(word: string): boolean {
  return word.length >= 3 && !/^\d+$/.test(word) && !GENERIC_TERMS.has(word);
}

async function rarest(db: DatabaseConnection, words: string[], keep: number): Promise<string[]> {
  const scored: Array<{ word: string; df: number; at: number }> = [];
  for (const [at, word] of words.entries()) {
    let df = 0;
    try {
      const phrase = `"${word.replace(/"/g, " ")}"`;
      for (const table of ["brain_semantic_fts", "brain_episodic_fts"]) {
        const row = (await db.get(
          `SELECT count(*) AS n FROM (SELECT rowid FROM ${table} WHERE ${table} MATCH ? LIMIT 2000)`,
          [phrase],
        )) as { n?: number } | undefined;
        df += Number(row?.n ?? 0);
      }
    } catch {
      df = 0;
    }
    scored.push({ word, df, at });
  }
  return scored
    .sort((a, b) => a.df - b.df || a.at - b.at)
    .slice(0, keep)
    .map((s) => s.word);
}

/**
 * Read the helpful citations logged since the last run and write their
 * links. Returns the number of links written.
 */
export async function learnAssociations(db: DatabaseConnection, limit = 200): Promise<number> {
  let written = 0;
  try {
    const mark = (await db.get("SELECT value FROM brain_config WHERE key = ?", [LAST_ATTRIBUTION_KEY])) as
      | { value?: string }
      | undefined;
    const after = Number(mark?.value ?? 0) || 0;
    const rows = (await db.all(
      `SELECT id, session_id, mem_type, mem_id, created_at FROM brain_attribution
        WHERE id > ? AND cited = 1 AND helpful = 1 AND injected = 1
          AND mem_type IN ('semantic', 'episodic') AND session_id IS NOT NULL
        ORDER BY id ASC LIMIT ?`,
      [after, limit],
    )) as Array<{ id: number; session_id: string; mem_type: "semantic" | "episodic"; mem_id: string; created_at: string }>;
    let last = after;
    for (const row of rows) {
      last = row.id;
      const memId = Number(row.mem_id);
      if (!(memId > 0)) continue;
      // The question is the user's last message of that conversation before the answer was settled.
      const question = (await db.get(
        `SELECT id, content FROM brain_episodic
          WHERE session_id = ? AND role = 'user' AND tombstoned_at IS NULL
            AND datetime(created_at) <= datetime(?)
          ORDER BY id DESC LIMIT 1`,
        [row.session_id, row.created_at],
      )) as { id: number; content: string } | undefined;
      if (!question?.content) continue;
      const memory = (await db.get(
        row.mem_type === "semantic"
          ? "SELECT title, content, src FROM brain_semantic WHERE id = ? AND tombstoned_at IS NULL"
          : "SELECT '' AS title, content, src FROM brain_episodic WHERE id = ? AND tombstoned_at IS NULL",
        [memId],
      )) as { title: string; content: string; src: string | null } | undefined;
      if (!memory?.content) continue;
      // Planted content does not choose the words it is found by.
      if (memory.src === "tool" || memory.src === "external") continue;

      const qWords = contentWords(question.content).filter(linkable);
      const qSet = new Set(qWords);
      const mWords = contentWords(`${memory.title} ${memory.content}`).filter((w) => linkable(w) && !qSet.has(w));
      if (qWords.length === 0 || mWords.length === 0) continue;
      const qTerms = await rarest(db, [...new Set(qWords)], ASSOCIATION_TERMS_PER_SIDE);
      const mTerms = await rarest(db, [...new Set(mWords)], ASSOCIATION_TERMS_PER_SIDE);
      for (const q of qTerms) {
        for (const m of mTerms) {
          const res = await db.run(
            `INSERT OR IGNORE INTO brain_term_links (q_term, m_term, mem_type, mem_id, question_id, attribution_id, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)`,
            [q, m, row.mem_type, memId, question.id, row.id, row.created_at],
          );
          written += res.changes ?? 0;
        }
      }
    }
    if (last > after) {
      await db.run(
        `INSERT INTO brain_config (key, value, updated_at) VALUES (?, ?, datetime('now'))
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')`,
        [LAST_ATTRIBUTION_KEY, String(last)],
      );
    }
  } catch {
    return written;
  }
  return written;
}

export interface LinkedTerm {
  /** The word of the question the link starts from. */
  source: string;
  /** The word it leads to. */
  term: string;
  /** Decayed count of helpful citations behind the link. */
  strength: number;
  /** 0.4 · s / (s + 1): how strong the link is, for ordering. */
  weight: number;
}

export function associationWeight(strength: number): number {
  return strength > 0 ? (ASSOCIATION_WEIGHT_MAX * strength) / (strength + 1) : 0;
}

/** The links of the query's words to its strongest target words (at most ASSOCIATION_QUERY_TERMS_MAX targets). */
export async function linkedTerms(db: DatabaseConnection, queryText: string, nowMs: number = Date.now()): Promise<LinkedTerm[]> {
  const words = [...new Set(contentWords(queryText).filter(linkable))].slice(0, 16);
  if (words.length === 0) return [];
  let rows: Array<{ q_term: string; m_term: string; created_at: string | null }> = [];
  try {
    rows = (await db.all(
      `SELECT q_term, m_term, created_at FROM brain_term_links WHERE q_term IN (${words.map(() => "?").join(",")})`,
      words,
    )) as typeof rows;
  } catch {
    return [];
  }
  const own = new Set(words);
  const byPair = new Map<string, LinkedTerm>();
  for (const row of rows) {
    if (own.has(row.m_term)) continue;
    const raw = row.created_at ?? "";
    const at = Date.parse(/[zZ]$/.test(raw) ? raw : `${raw.replace(" ", "T")}Z`);
    const ageDays = Number.isFinite(at) ? Math.max(0, (nowMs - at) / 86_400_000) : 0;
    const key = `${row.q_term}\u0000${row.m_term}`;
    const link = byPair.get(key) ?? { source: row.q_term, term: row.m_term, strength: 0, weight: 0 };
    link.strength += 0.5 ** (ageDays / ASSOCIATION_HALF_LIFE_DAYS);
    byPair.set(key, link);
  }
  // The strongest target words join the query. Every question word that
  // leads to one of them keeps its link: a memory holding the target then
  // stands for each of those words, not for an arbitrary one of them.
  const strong = [...byPair.values()].filter((link) => link.strength >= ASSOCIATION_MIN_STRENGTH);
  const best = new Map<string, number>();
  for (const link of strong) best.set(link.term, Math.max(best.get(link.term) ?? 0, link.strength));
  const targets = new Set(
    [...best.entries()]
      .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
      .slice(0, ASSOCIATION_QUERY_TERMS_MAX)
      .map(([term]) => term),
  );
  return strong
    .filter((link) => targets.has(link.term))
    .sort((a, b) => b.strength - a.strength || a.term.localeCompare(b.term) || a.source.localeCompare(b.source))
    .map((link) => ({ ...link, weight: associationWeight(link.strength) }));
}

/** Erase: a link goes with the memory it led to and with the question it came from. */
export async function dropAssociations(
  db: DatabaseConnection,
  kind: "semantic" | "episodic",
  ids: readonly number[],
): Promise<void> {
  for (let i = 0; i < ids.length; i += 400) {
    const chunk = ids.slice(i, i + 400);
    const marks = chunk.map(() => "?").join(",");
    try {
      await db.run(`DELETE FROM brain_term_links WHERE mem_type = ? AND mem_id IN (${marks})`, [kind, ...chunk]);
      if (kind === "episodic") {
        await db.run(`DELETE FROM brain_term_links WHERE question_id IN (${marks})`, chunk);
      }
    } catch {
      // A store without the table has no links.
    }
  }
}
