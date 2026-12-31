/**
 * Coverage of a query by a memory (KMS Part V, Stage 4; docs/mem-impl.md FIX-24).
 *
 *   cov(m, q) = Σ idf(t) over query terms t that m holds
 *             / Σ idf(t) over query terms t that the corpus knows
 *
 * The fused score is built from ranks, so it cannot say "nothing here is
 * relevant": the best of a set of unrelated memories still ranks first. Before
 * a calibration that sees coverage exists, a memory whose only evidence is
 * term overlap is kept only if it holds a minimum share of the query's IDF
 * mass:
 *
 *   floor(n) = min(0.6, max(0.1, 1.2 / n))   for n known query terms
 *
 * One departure from the server's rule, which ignores a query term that no
 * stored memory contains. A server store is large and knows nearly every
 * word; a local store is small, and the words it does not know are usually
 * the ones the question is about ("mutex", "semaphore"). Ignoring them made a
 * memory that shares one filler word with such a question hold "all" of it.
 * Here an unknown term stays in the denominator at half the weight of a term
 * one memory holds: it may be what the question is about, or only how the
 * question was phrased ("which file wins" for a note that says "precedence").
 * As the store grows fewer terms are unknown and the two rules converge.
 *
 * Whether a memory holds a term, and how many memories do, is asked of the
 * FTS index itself (`MATCH "term"`), so stemming, CJK bigrams and whatever
 * else the index does to text apply to the query and the memory alike. No
 * second tokenizer has to agree with the first.
 */
import type { DatabaseConnection } from "../../../util/refreshIndex.js";
import { COMMON_SOFTWARE_TERMS } from "./commonTerms.js";
import { synonymsOf } from "./EnhancedSemantic.js";
import { compoundIdentifiers } from "./identTerms.js";
import { contentWords } from "./RetrievalQuery.js";

/** Most query terms measured. A longer query is cut to its first terms. */
export const COVERAGE_TERM_CAP = 24;
/** A document frequency is counted up to this many memories. */
export const COVERAGE_DF_CAP = 5000;
/** Candidate ids per `rowid IN (…)` probe. */
const ID_CHUNK = 400;

/**
 * Words that say what to do, not what about. They are in nearly every request
 * and every note, but a small store cannot know that from its own counts
 * (with 20 memories "build" looks rare), so their weight is fixed low.
 */
export const GENERIC_TERMS: ReadonlySet<string> = new Set([
  "write", "make", "use", "using", "used", "add", "adding", "added", "create", "change", "changed",
  "update", "updated", "fix", "fixed", "fixing", "build", "run", "running", "runs", "set", "get",
  "new", "old", "need", "needs", "want", "work", "works", "working", "code", "file", "files",
  "thing", "things", "help", "show", "check", "implement", "try", "find", "convert", "say", "says",
  "one", "two", "first", "last", "put", "without", "instead", "getting", "see", "seeing", "look",
  "error", "errors", "issue", "problem", "wrong", "fail", "fails", "failed", "failing", "broke", "broken",
  "test", "tests", "function", "functions", "method", "class", "variable", "value", "values",
  "return", "returns", "name", "names", "line", "lines", "message", "string", "number", "list",
  "explain", "difference", "between", "many", "much", "every", "each", "some", "any", "all", "more",
  // Words addressed to the assistant about remembering, not about a subject.
  "recall", "remember", "remind", "memory", "memories", "note", "notes", "tell", "know",
  // Path furniture: nearly every path has these segments and extensions.
  "src", "lib", "dist", "packages", "apps", "pkg", "index", "main", "app",
  "ts", "tsx", "js", "jsx", "py", "rs", "go", "md", "json", "yaml", "yml", "toml", "sql",
]);
export const GENERIC_TERM_WEIGHT = 0.25;
/**
 * A rule-based synonym a memory holds stands in for the query term at this
 * share of the term's weight ("login" for "auth"). It never counts as the
 * term itself.
 */
export const SYNONYM_STAND_IN_WEIGHT = 0.5;
/**
 * FIX-27: a memory that holds the parts of a query identifier next to each
 * other ("rate limiter" for `RateLimiter`) holds the identifier, written in
 * words. A little under the identifier itself.
 */
export const IDENT_PARTS_STAND_IN_WEIGHT = 0.8;
/**
 * NEW-12: a query term found among a memory's expansion terms (words a model
 * wrote for it, which the memory itself does not contain) counts half.
 */
export const EXPANSION_WEIGHT = 0.5;
/** Weight of a query term no memory holds, relative to a term one memory holds. */
export const UNKNOWN_TERM_WEIGHT = 0.5;

export interface CoverageTerm {
  term: string;
  /** Memories that hold the term (both stores), capped at COVERAGE_DF_CAP each. */
  df: number;
  /**
   * BM25 idf, scaled down for a generic term. A term no memory holds weighs
   * UNKNOWN_TERM_WEIGHT of one a single memory holds.
   */
  weight: number;
}

export interface QueryCoverage {
  terms: CoverageTerm[];
  /** Query terms some memory holds. 0 = the store knows nothing of the query. */
  known: number;
  /** Minimum share a term-overlap-only memory needs. */
  floor: number;
  /** candidate key (`semantic:12`) → share of the query's IDF mass it holds, in [0, 1]. */
  byKey: Map<string, number>;
  /** candidate key → the query terms it holds. */
  termsByKey: Map<string, string[]>;
}

/** `min(0.6, max(0.1, 1.2 / n))`; 0 when no query term is known (nothing to hold). */
export function coverageFloor(knownTerms: number): number {
  if (!Number.isFinite(knownTerms) || knownTerms <= 0) return 0;
  return Math.min(0.6, Math.max(0.1, 1.2 / knownTerms));
}

/** A question with at least this many specific terms needs more than one ordinary shared word. */
export const LONE_WORD_MIN_TERMS = 5;

/** The question's own term behind a held entry (`+term`, `~term`, `term→linked`, `term≈"parts"`). */
function heldQueryTerm(entry: string): string {
  return entry.replace(/^[+~]/, "").split(/[→≈]/)[0];
}

/**
 * One shared word is weak support when the question says several specific
 * things: "how do I undo my last commit but keep its changes" shares
 * "commit" with a note on commit naming and nothing else. In a small store
 * every word is rare, so the IDF share alone lets that through. A memory
 * whose whole support is one word that is common in software work generally
 * (`commonTerms.ts`; a project's own name, an identifier, a number or an
 * error code is not on that list and stays full evidence) on a question
 * with LONE_WORD_MIN_TERMS or more specific terms holds no share.
 */
export function loneOrdinaryWord(held: readonly string[], specificTerms: number): boolean {
  if (specificTerms < LONE_WORD_MIN_TERMS) return false;
  const specific = [...new Set(held.map(heldQueryTerm))].filter((t) => !GENERIC_TERMS.has(t));
  return specific.length === 1 && COMMON_SOFTWARE_TERMS.has(specific[0]);
}

export function bm25Idf(df: number, n: number): number {
  if (df <= 0 || n <= 0) return 0;
  return Math.log(1 + (Math.max(n, df) - df + 0.5) / (df + 0.5));
}

/** One term as an FTS5 string: tokenized by the index, never parsed as syntax. */
function matchTerm(term: string): string {
  return `"${term.replace(/"/g, " ")}"`;
}

const OWN_COLUMNS = "{title content keywords}";

const TABLES = {
  semantic: "brain_semantic_fts",
  episodic: "brain_episodic_fts",
} as const;

async function documentCount(db: DatabaseConnection, table: string): Promise<number> {
  try {
    const row = (await db.get(`SELECT count(*) AS n FROM ${table}_docsize`)) as { n?: number } | undefined;
    return Number(row?.n ?? 0);
  } catch {
    return 0;
  }
}

async function documentFrequency(
  db: DatabaseConnection,
  table: string,
  term: string,
  columns?: string,
): Promise<number> {
  try {
    const row = (await db.get(
      `SELECT count(*) AS n FROM (SELECT rowid FROM ${table} WHERE ${table} MATCH ? LIMIT ${COVERAGE_DF_CAP})`,
      [columns ? `${columns} : ${matchTerm(term)}` : matchTerm(term)],
    )) as { n?: number } | undefined;
    return Number(row?.n ?? 0);
  } catch {
    return 0;
  }
}

async function holders(
  db: DatabaseConnection,
  table: string,
  term: string,
  ids: number[],
  /** Restrict the match to these FTS columns (`{title content}` or `expansion`). */
  columns?: string,
): Promise<number[]> {
  const out: number[] = [];
  for (let i = 0; i < ids.length; i += ID_CHUNK) {
    const chunk = ids.slice(i, i + ID_CHUNK);
    try {
      const rows = (await db.all(
        `SELECT rowid AS id FROM ${table} WHERE ${table} MATCH ? AND rowid IN (${chunk.map(() => "?").join(",")})`,
        [columns ? `${columns} : ${matchTerm(term)}` : matchTerm(term), ...chunk],
      )) as Array<{ id: number }>;
      for (const row of rows) out.push(Number(row.id));
    } catch {
      // A term the tokenizer reduces to nothing matches nothing.
    }
  }
  return out;
}

/**
 * Measure how much of `queryText` each candidate holds. Costs two indexed
 * probes per query term and store; nothing is read from the memories.
 */
export async function measureCoverage(
  db: DatabaseConnection,
  queryText: string,
  candidates: ReadonlyArray<{ type: "semantic" | "episodic"; id: number }>,
  /**
   * Learned associations of the query's words (NEW-12): a memory that holds
   * the linked word, and not the query's word itself, is credited with that
   * word. Passed in so this module does not read the link table.
   */
  links: ReadonlyArray<{ source: string; term: string; weight: number }> = [],
): Promise<QueryCoverage> {
  const words = contentWords(queryText).slice(0, COVERAGE_TERM_CAP);
  // `ratelimiter` (as the query's content word) → "rate limiter" (a phrase).
  const partsPhrase = new Map<string, string>();
  for (const { identifier, parts } of compoundIdentifiers(queryText)) {
    partsPhrase.set(identifier.toLowerCase(), parts.join(" "));
  }
  const ids = {
    semantic: candidates.filter((c) => c.type === "semantic").map((c) => c.id),
    episodic: candidates.filter((c) => c.type === "episodic").map((c) => c.id),
  };
  const total =
    (await documentCount(db, TABLES.semantic)) + (await documentCount(db, TABLES.episodic));

  const terms: CoverageTerm[] = [];
  const held = new Map<string, Array<{ term: string; weight: number }>>();
  const viaExpansion = new Set<string>();
  for (const term of words) {
    // How many memories *say* the word. A word some memory only has as an
    // expansion term is still a word no memory says: counting it would make
    // every other memory's share of the question smaller for no reason.
    const df =
      (await documentFrequency(db, TABLES.semantic, term, OWN_COLUMNS)) +
      (await documentFrequency(db, TABLES.episodic, term));
    const weight =
      bm25Idf(Math.max(1, df), Math.max(total, 2)) *
      (GENERIC_TERMS.has(term) ? GENERIC_TERM_WEIGHT : 1) *
      (df > 0 ? 1 : UNKNOWN_TERM_WEIGHT);
    terms.push({ term, df, weight });
    const standIns = synonymsOf(term);
    for (const kind of ["semantic", "episodic"] as const) {
      if (ids[kind].length === 0) continue;
      // A memory's own words are its title, content and keywords. A word it
      // only has as an expansion term was written for it, and counts half.
      const own = new Set(
        df > 0 ? await holders(db, TABLES[kind], term, ids[kind], kind === "semantic" ? OWN_COLUMNS : undefined) : [],
      );
      for (const id of own) {
        const key = `${kind}:${id}`;
        const list = held.get(key) ?? [];
        list.push({ term, weight });
        held.set(key, list);
      }
      if (kind === "semantic") {
        for (const id of await holders(db, TABLES[kind], term, ids[kind], "expansion")) {
          if (own.has(id)) continue;
          own.add(id);
          viaExpansion.add(term);
          const key = `${kind}:${id}`;
          const list = held.get(key) ?? [];
          list.push({ term: `+${term}`, weight: weight * EXPANSION_WEIGHT });
          held.set(key, list);
        }
      }
      const phrase = partsPhrase.get(term);
      if (phrase) {
        for (const id of await holders(db, TABLES[kind], phrase, ids[kind])) {
          if (own.has(id)) continue;
          own.add(id);
          const key = `${kind}:${id}`;
          const list = held.get(key) ?? [];
          list.push({ term: `${term}≈"${phrase}"`, weight: weight * IDENT_PARTS_STAND_IN_WEIGHT });
          held.set(key, list);
        }
      }
      for (const link of links) {
        if (link.source !== term || !(link.weight > 0)) continue;
        for (const id of await holders(db, TABLES[kind], link.term, ids[kind])) {
          if (own.has(id)) continue;
          own.add(id);
          viaExpansion.add(term);
          const key = `${kind}:${id}`;
          const list = held.get(key) ?? [];
          // The linked word stands in for the query's word: the memory holds
          // what this question's word has led to before. `link.weight` is its
          // reduced weight for ranking, not a discount on coverage.
          list.push({ term: `${term}→${link.term}`, weight });
          held.set(key, list);
        }
      }
      if (standIns.length === 0) continue;
      const viaSynonym = new Set<number>();
      for (const synonym of standIns) {
        for (const id of await holders(db, TABLES[kind], synonym, ids[kind])) {
          if (!own.has(id)) viaSynonym.add(id);
        }
      }
      for (const id of viaSynonym) {
        const key = `${kind}:${id}`;
        const list = held.get(key) ?? [];
        list.push({ term: `~${term}`, weight: weight * SYNONYM_STAND_IN_WEIGHT });
        held.set(key, list);
      }
    }
  }

  // Known to the store: some memory says the word, or a candidate has it as
  // an expansion term. With none known there is nothing to measure against.
  const known = terms.filter((t) => t.df > 0 || viaExpansion.has(t.term));
  const mass = terms.reduce((sum, t) => sum + t.weight, 0);
  // The floor counts the terms that say what the question is about.
  const specific = terms.filter((t) => !GENERIC_TERMS.has(t.term)).length;
  const byKey = new Map<string, number>();
  const termsByKey = new Map<string, string[]>();
  for (const candidate of candidates) {
    const key = `${candidate.type}:${candidate.id}`;
    const list = held.get(key) ?? [];
    const share = mass > 0 ? Math.min(1, list.reduce((sum, t) => sum + t.weight, 0) / mass) : 0;
    byKey.set(key, loneOrdinaryWord(list.map((t) => t.term), specific) ? 0 : share);
    termsByKey.set(key, list.map((t) => t.term));
  }
  return {
    terms,
    known: known.length,
    floor: coverageFloor(Math.max(1, specific)),
    byKey,
    termsByKey,
  };
}

/**
 * Keep the items that hold at least the floor's share of the query. Used by
 * search paths outside fusion (the LIKE fallback), so that a path which runs
 * because fusion found nothing cannot bring back what the floor removed.
 * When the index knows none of the query's terms there is nothing to measure
 * and the items are returned as they are.
 */
export async function keepAboveCoverageFloor<T>(
  db: DatabaseConnection,
  queryText: string,
  items: readonly T[],
  ref: (item: T) => { type: "semantic" | "episodic"; id: number },
): Promise<T[]> {
  if (items.length === 0) return [];
  const refs = items.map(ref);
  const coverage = await measureCoverage(db, queryText, refs);
  if (coverage.known === 0) return [...items];
  return items.filter((_, i) => (coverage.byKey.get(`${refs[i].type}:${refs[i].id}`) ?? 0) >= coverage.floor);
}
