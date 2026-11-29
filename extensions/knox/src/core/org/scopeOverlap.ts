/**
 * Scope overlap (ORG-063): can two tickets touch the same file?
 *
 * Lexical and conservative: `globsMayOverlap` answers false only when no
 * path can match both globs, so two tickets it calls disjoint can never
 * write the same file. It may answer true for globs that do not really
 * intersect (e.g. two mid-segment wildcards); the cost of that is running
 * two tickets one after the other, never a conflict.
 *
 * Globs follow the scope semantics of `pathMatchesGlob`
 * (`tools/globMatch.ts`): `*` and `?` stay in a segment, `**` spans
 * segments, a bare filename glob matches at any depth.
 */

import { globToRegExp, normalizeGlobPattern } from "../tools/globMatch";
import type { Ticket } from "./types";

const WILD = /[*?]/;

function literalPrefix(segment: string): string {
  const i = segment.search(WILD);
  return i < 0 ? segment : segment.slice(0, i);
}

function literalSuffix(segment: string): string {
  let i = segment.length;
  while (i > 0 && !WILD.test(segment[i - 1])) {
    i--;
  }
  return segment.slice(i);
}

/** Can one path segment match both segment patterns? */
function segmentsMayMatch(a: string, b: string): boolean {
  const wa = WILD.test(a);
  const wb = WILD.test(b);
  if (!wa && !wb) {
    return a === b;
  }
  if (!wa) {
    return globToRegExp(b).test(a);
  }
  if (!wb) {
    return globToRegExp(a).test(b);
  }
  // Both wild: disjoint only if their literal ends cannot agree.
  const pa = literalPrefix(a);
  const pb = literalPrefix(b);
  const sa = literalSuffix(a);
  const sb = literalSuffix(b);
  const prefixOk = pa.startsWith(pb) || pb.startsWith(pa);
  const suffixOk = sa.endsWith(sb) || sb.endsWith(sa);
  return prefixOk && suffixOk;
}

/** True unless no path can match both globs. */
export function globsMayOverlap(a: string, b: string): boolean {
  const sa = normalizeGlobPattern(a).split("/").filter((s) => s !== "");
  const sb = normalizeGlobPattern(b).split("/").filter((s) => s !== "");
  // `**` inside a segment (`a**b`) spans segments in the regex: give up and say yes.
  if ([...sa, ...sb].some((s) => s.includes("**") && s !== "**")) {
    return true;
  }
  const seen = new Set<string>();
  const walk = (i: number, j: number): boolean => {
    const key = `${i},${j}`;
    if (seen.has(key)) {
      return false;
    }
    seen.add(key);
    if (i === sa.length && j === sb.length) {
      return true;
    }
    if (i < sa.length && sa[i] === "**") {
      if (walk(i + 1, j) || (j < sb.length && walk(i, j + 1))) {
        return true;
      }
    }
    if (j < sb.length && sb[j] === "**") {
      if (walk(i, j + 1) || (i < sa.length && walk(i + 1, j))) {
        return true;
      }
    }
    if (i === sa.length || j === sb.length) {
      return false;
    }
    if (sa[i] === "**" || sb[j] === "**") {
      return false; // handled above
    }
    return segmentsMayMatch(sa[i], sb[j]) && walk(i + 1, j + 1);
  };
  return walk(0, 0);
}

/** The first pair of scope globs that may overlap, or undefined when the scopes are disjoint. */
export function scopeOverlap(a: readonly string[], b: readonly string[]): [string, string] | undefined {
  for (const x of a) {
    for (const y of b) {
      if (globsMayOverlap(x, y)) {
        return [x, y];
      }
    }
  }
  return undefined;
}

/** Does `a` depend on `b`, directly or through other tickets in `byId`? */
export function dependsOn(a: Ticket, b: string, byId: ReadonlyMap<string, Ticket>): boolean {
  const stack = [...a.deps];
  const seen = new Set<string>();
  while (stack.length) {
    const id = stack.pop()!;
    if (id === b) {
      return true;
    }
    if (seen.has(id)) {
      continue;
    }
    seen.add(id);
    stack.push(...(byId.get(id)?.deps ?? []));
  }
  return false;
}

/** Pairs of tickets whose scopes may overlap and that are not ordered by a dependency. */
export function unorderedOverlaps(tickets: readonly Ticket[]): { a: string; b: string; globs: [string, string] }[] {
  const byId = new Map(tickets.map((t) => [t.id, t]));
  const out: { a: string; b: string; globs: [string, string] }[] = [];
  for (let i = 0; i < tickets.length; i++) {
    for (let j = i + 1; j < tickets.length; j++) {
      const a = tickets[i];
      const b = tickets[j];
      if (dependsOn(a, b.id, byId) || dependsOn(b, a.id, byId)) {
        continue;
      }
      const globs = scopeOverlap(a.scope, b.scope);
      if (globs) {
        out.push({ a: a.id, b: b.id, globs });
      }
    }
  }
  return out;
}
