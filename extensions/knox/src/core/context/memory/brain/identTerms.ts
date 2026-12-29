/**
 * Identifier parts (docs/mem-impl.md, FIX-27).
 *
 * The FTS tokenizer keeps `fetchWithRetry` as one token, so a question about
 * "retry" or "the rate limiter" never met `fetchWithRetry` or `RateLimiter`.
 * The parts of every compound identifier in a memory are written to a column
 * of their own (`lex_extra`) that the FTS triggers index beside the content:
 *
 *   fetchWithRetry  → fetch with retry
 *   RateLimiter     → rate limiter
 *   HTTPServerV2    → http server v2
 *
 * snake_case, kebab-case and dotted names are already split by the tokenizer
 * and need nothing. The parts are derived from the memory's text, so they are
 * blanked with it on erase.
 */

/** A token with an inner capital or a letter/digit boundary: camelCase, PascalCase, HTTPServer, v2Client. */
const COMPOUND = /[A-Za-z][A-Za-z0-9]*(?:[a-z0-9][A-Z]|[A-Z]{2}[a-z]|[A-Za-z][0-9]|[0-9][A-Za-z])[A-Za-z0-9]*/g;

/** Most distinct parts kept for one memory. */
export const IDENT_PARTS_MAX = 96;

/** `fetchWithRetry` → ["fetch", "with", "retry"]. Empty when the token is not compound. */
export function splitIdentifier(token: string): string[] {
  const parts = token
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
    .replace(/([A-Za-z])([0-9])/g, "$1 $2")
    .replace(/([0-9])([A-Za-z])/g, "$1 $2")
    .split(/\s+/)
    .map((p) => p.toLowerCase())
    .filter((p) => p.length > 0);
  return parts.length > 1 ? parts : [];
}

/** Compound identifiers of `text`, each with its parts, in text order, without repeats. */
export function compoundIdentifiers(text: string | null | undefined): Array<{ identifier: string; parts: string[] }> {
  const out: Array<{ identifier: string; parts: string[] }> = [];
  const seen = new Set<string>();
  for (const match of String(text ?? "").matchAll(COMPOUND)) {
    const identifier = match[0];
    const key = identifier.toLowerCase();
    if (seen.has(key)) continue;
    const parts = splitIdentifier(identifier);
    if (parts.length === 0) continue;
    seen.add(key);
    out.push({ identifier, parts });
  }
  return out;
}

/**
 * The `lex_extra` value for a memory: the parts of its compound identifiers,
 * each identifier's parts kept adjacent so a phrase query finds them.
 * '' when the text has none (a row that needs no backfill).
 */
export function identifierPartsText(...texts: Array<string | null | undefined>): string {
  const groups: string[] = [];
  let count = 0;
  const seen = new Set<string>();
  for (const text of texts) {
    for (const { parts } of compoundIdentifiers(text)) {
      const group = parts.join(" ");
      if (seen.has(group)) continue;
      if (count + parts.length > IDENT_PARTS_MAX) return groups.join(" . ");
      seen.add(group);
      groups.push(group);
      count += parts.length;
    }
  }
  // " . " keeps two identifiers from forming a phrase across their boundary.
  return groups.join(" . ");
}
