/**
 * Query classes (docs/mem-impl.md, NEW-11; KMS Part V, note 63).
 *
 * One set of channel weights serves two kinds of question badly. A question
 * that names a symbol, a path or an error string is answered by the memory
 * that holds that exact string, and an association two hops away is noise.
 * A question in plain words ("how do we handle retries?") has no exact
 * string, and the graph and the summary tree are what find the answer.
 *
 * The class is read from the question by rule, and scales the channel
 * weights in force (shipped or learned) by a fixed, bounded factor:
 *
 *   exact       a compound identifier, a path, a quoted or backticked string,
 *               an error code: exact-match up, association down
 *   conceptual  a how / why / what question in plain words, at least four
 *               words and nothing exact: association up, exact-match down
 *   general     everything else: weights as they are
 *
 * A caller that passes its own weights is not rescaled.
 */
import { compoundIdentifiers } from "./identTerms.js";
import type { ChannelWeights } from "./memoryOutcomes.js";

export type QueryClass = "exact" | "conceptual" | "general";

export const CLASS_FACTORS: Record<QueryClass, ChannelWeights> = {
  exact: { lexical: 1, ripgrep: 1.5, graph: 0.6, tree: 0.6 },
  conceptual: { lexical: 1, ripgrep: 0.8, graph: 1.4, tree: 1.4 },
  general: { lexical: 1, ripgrep: 1, graph: 1, tree: 1 },
};

const PATH = /(?:^|[\s"'`(])[./~]?(?:[\w-]+\/)+[\w.-]+|\b[\w-]+\.(?:ts|tsx|js|jsx|py|rs|go|java|rb|php|c|cc|cpp|h|cs|kt|swift|json|ya?ml|toml|md|sql|sh)\b/;
const QUOTED = /`[^`\n]{2,}`|"[^"\n]{3,}"/;
const ERROR_CODE = /\b(?:E[A-Z]{3,}|[A-Z]{2,}\d{3,}|TS\d{3,}|0x[0-9a-fA-F]{2,})\b|\b\w+(?:Error|Exception)\b/;
const SNAKE = /\b[A-Za-z][A-Za-z0-9]*_[A-Za-z0-9_]+\b/;
const CONCEPTUAL = /^\s*(?:how|why|what|when|where|which|who|should|can|could|do|does|is|are|explain|describe)\b|[?？]\s*$|为什么|怎么|如何|是否/i;

export function classifyQuery(query: string): QueryClass {
  const text = String(query ?? "").trim();
  if (!text) return "general";
  if (compoundIdentifiers(text).length > 0 || SNAKE.test(text) || PATH.test(text) || QUOTED.test(text) || ERROR_CODE.test(text)) {
    return "exact";
  }
  const words = text.split(/\s+/).filter(Boolean).length;
  if (CONCEPTUAL.test(text) && (words >= 4 || /[\u4e00-\u9fff]{6,}/.test(text))) return "conceptual";
  return "general";
}

export function weightsForClass(weights: ChannelWeights, cls: QueryClass): ChannelWeights {
  const f = CLASS_FACTORS[cls];
  return {
    lexical: weights.lexical * f.lexical,
    ripgrep: weights.ripgrep * f.ripgrep,
    graph: weights.graph * f.graph,
    tree: weights.tree * f.tree,
  };
}
