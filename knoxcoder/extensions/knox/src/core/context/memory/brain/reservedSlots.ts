/**
 * MEM-66 — reserved candidate slots for tree-routed leaves.
 *
 * Candidates = top `fusedCap` fused **plus** every tree-routed leaf
 * (≤ `B·b`, or `tree_reserved_slots` when that is set). Other channels
 * can add, never evict a tree-routed leaf.
 */

export interface ReservedRanked {
  key: string;
}

export function resolveReservedTreeSlots(input: {
  configured: number;
  beam: number;
  branching: number;
}): number {
  if (Number.isFinite(input.configured) && input.configured > 0) {
    return Math.floor(input.configured);
  }
  const beam = Math.max(1, Math.floor(input.beam) || 1);
  const branching = Math.max(1, Math.floor(input.branching) || 1);
  return beam * branching;
}

/**
 * Keep the fused head, then append tree-routed keys that the head dropped,
 * in the original rank order, up to `reservedCap`.
 */
export function mergeReservedCandidates<T extends ReservedRanked>(
  ranked: readonly T[],
  fusedCap: number,
  treeKeys: ReadonlySet<string>,
  reservedCap: number,
): T[] {
  const cap = Math.max(1, Math.floor(fusedCap) || 1);
  const extra = Math.max(0, Math.floor(reservedCap) || 0);
  const head = ranked.slice(0, cap);
  if (extra <= 0 || treeKeys.size === 0) return head;
  const seen = new Set(head.map((r) => r.key));
  const out = [...head];
  let added = 0;
  for (const row of ranked) {
    if (seen.has(row.key)) continue;
    if (!treeKeys.has(row.key)) continue;
    out.push(row);
    seen.add(row.key);
    if (++added >= extra) break;
  }
  return out;
}

/**
 * NEW-07: the lexical route. A memory that holds every term the question
 * asks about is admitted whatever rank fusion and the cut made of it. The
 * lexical channel already ranks it first among lexical hits; this protects
 * it from the hits of the other channels, the priors and a calibrated θ,
 * any of which can put it below the cut.
 */
export const LEXICAL_RESERVED_SLOTS = 4;
/** A share this close to 1 is "every term", allowing for rounding. */
export const FULL_COVERAGE_MIN = 0.999;
/** With one term, "holds every term" says no more than any lexical hit. */
export const FULL_COVERAGE_MIN_TERMS = 2;

/**
 * `kept` after the cut, plus up to `reservedCap` rows of `ranked` whose key is
 * in `fullKeys` and that the cut dropped. When that exceeds `limit`, the
 * lowest rows that are neither reserved nor pinned give way. Order is by score.
 */
export function keepFullCoverage<T extends ReservedRanked & { score: number; pinned?: boolean }>(
  ranked: readonly T[],
  kept: readonly T[],
  fullKeys: ReadonlySet<string>,
  limit: number,
  reservedCap: number = LEXICAL_RESERVED_SLOTS,
): T[] {
  if (fullKeys.size === 0 || reservedCap <= 0) return [...kept];
  const have = new Set(kept.map((r) => r.key));
  const added: T[] = [];
  for (const row of ranked) {
    if (added.length >= reservedCap) break;
    if (have.has(row.key) || !fullKeys.has(row.key)) continue;
    added.push(row);
  }
  if (added.length === 0) return [...kept];
  const protectedKeys = new Set(added.map((r) => r.key));
  const out = [...kept, ...added].sort((a, b) => b.score - a.score);
  const cap = Math.max(1, Math.floor(limit) || 1);
  for (let i = out.length - 1; i >= 0 && out.length > cap; i--) {
    if (protectedKeys.has(out[i].key) || out[i].pinned) continue;
    out.splice(i, 1);
  }
  return out;
}
