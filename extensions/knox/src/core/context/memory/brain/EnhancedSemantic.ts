/**
 * EnhancedSemantic — Rule-based synonym/concept expansion for local fusion (IMP-12 / REL-16).
 * Pure FTS-friendly expansion; no ML models.
 *
 * REL-16: whole-token match only, at most one group, at most 3 additions,
 * never expand continuation queries.
 */

/**
 * FIX-26: a group holds words that mean the same thing in a codebase, so that
 * one may stand in for another. Three groups used to pair words that only
 * share a topic and were written to make a benchmark query hit ("invoice" ≈
 * "cents", "settings card" ≈ "storybook", "icon-only" ≈ "aria"); they are
 * gone. A vocabulary gap between a question and a note is closed by learning
 * it from use, not by listing it here (docs/mem-impl.md, NEW-12).
 */
const SYNONYM_GROUPS: string[][] = [
  ["auth", "authentication", "login", "signin", "sign-in"],
  ["config", "configuration", "settings", "preferences"],
  ["bug", "defect", "issue"],
  ["test", "tests", "testing", "spec", "specs"],
  ["refactor", "cleanup", "restructure", "reorganize"],
  ["endpoint", "route", "handler"],
  ["db", "database"],
  ["postgres", "postgresql", "pg"],
  ["ui", "frontend", "gui"],
  ["deploy", "deployment", "release", "rollout"],
  ["fix", "patch", "repair"],
  ["performance", "perf", "latency", "speed"],
  ["a11y", "accessibility", "accessible"],
  ["dependency", "dependencies", "deps"],
  ["repo", "repository"],
  ["env", "environment"],
  ["docs", "documentation"],
  ["ci", "pipeline"],
  ["k8s", "kubernetes"],
  ["js", "javascript"],
  ["ts", "typescript"],
];

const MAX_SYNONYM_ADDITIONS = 3;

export interface SynonymExpandOptions {
  /** REL-16: continuation queries must not explode the search. */
  continuation?: boolean;
}

function queryTokens(query: string): string[] {
  return query
    .toLowerCase()
    .split(/[^\w-]+/)
    .filter((t) => t.length > 2);
}

function termParts(term: string): string[] {
  return term.toLowerCase().split(/[^\w-]+/).filter((t) => t.length > 0);
}

function termMatchesTokens(term: string, tokens: string[]): boolean {
  const parts = termParts(term);
  if (parts.length === 1) return tokens.includes(parts[0]);
  return parts.every((p) => p.length <= 2 || tokens.includes(p));
}

function termSpecificity(term: string): number {
  return termParts(term).length;
}

/**
 * The other members of every group that lists `term` as a whole word.
 * Used by coverage: a synonym a memory holds stands in for the query term at
 * a reduced weight (docs/mem-impl.md FIX-24 / FIX-26).
 */
export function synonymsOf(term: string): string[] {
  const needle = term.toLowerCase();
  const out = new Set<string>();
  for (const group of SYNONYM_GROUPS) {
    if (!group.includes(needle)) continue;
    for (const other of group) {
      if (other !== needle) out.add(other);
    }
  }
  return [...out];
}

/**
 * Extra synonym terms to OR into FTS5 (not concatenated into AND clauses).
 */
export function getSynonymAdditions(
  query: string,
  options?: SynonymExpandOptions,
): string[] {
  if (options?.continuation) return [];
  const tokens = queryTokens(query);
  if (tokens.length === 0) return [];

  const lower = query.toLowerCase();
  let best: { additions: string[]; specificity: number } | undefined;

  for (const group of SYNONYM_GROUPS) {
    const matchedTerms = group.filter((term) => termMatchesTokens(term, tokens));
    if (matchedTerms.length === 0) continue;
    const specificity = Math.max(...matchedTerms.map(termSpecificity));
    if (best && specificity <= best.specificity) continue;
    const additions: string[] = [];
    for (const term of group) {
      if (termMatchesTokens(term, tokens) || lower.includes(term)) continue;
      additions.push(term);
      if (additions.length >= MAX_SYNONYM_ADDITIONS) break;
    }
    best = { additions, specificity };
  }

  return best?.additions ?? [];
}

/**
 * Expand query with synonym terms for FTS5 OR matching.
 * Returns the original query if no synonyms match.
 */
export function expandQuerySynonyms(
  query: string,
  options?: SynonymExpandOptions,
): string {
  const additions = getSynonymAdditions(query, options);
  if (additions.length === 0) return query;
  return `${query} ${additions.join(" ")}`;
}
