/**
 * Bounded utility U and Value = R·U (revised Knox-MS Part IV, MEM-13).
 *
 *   U(m) = (h + κ I₀) / (h + u + κ) ∈ [0, 1],  κ = 5
 *   Value(m, t) = R(t, S_m) · U(m) ∈ [0, 1]
 *
 * I₀ is the prior. h / u increment on cited+helpful / correction (MEM-17) and
 * recipe replay ok/revert (MEM-18).
 * Default retrieve skips Value < θ_arch (archive, not DELETE). Value is derived —
 * never a sqlite column.
 *
 * MEM-21 retrieval score uses the same U and R as priors, not as competing
 * additive terms:
 *
 *   score = rel · (1 + η_U U) · (1 + η_R R),  η_U = 0.5, η_R = 0.3
 *
 * The product of the prior factors is in [1, (1+η_U)(1+η_R)] = [1, 1.95]
 * at theorem defaults. rel = 0 ⇒ score = 0 (relevance-dominance).
 */

import {
  type ForgettingParams,
  type StabilitySource,
  daysSince,
  defaultForgettingParams,
  resolveStability,
  retrievability,
} from "./Forgetting.js";
import { getTheoremParams } from "./memoryConfigAccess.js";

export const UTILITY_KAPPA_DEFAULT = 5;
export const ARCHIVE_VALUE_THRESHOLD = 0.05;
export const KAPPA_EPSILON = 1e-9;
export const DEFAULT_INITIAL_IMPORTANCE = 0.5;
/** Theorem η_U: score = rel · (1 + η_U U) · (1 + η_R R). */
export const ETA_UTILITY_DEFAULT = 0.5;
/** Theorem η_R. */
export const ETA_RETRIEVABILITY_DEFAULT = 0.3;
/** Prior product at U=R=0. */
export const PRIOR_FACTOR_MIN = 1;
/** (1+η_U)(1+η_R) at theorem defaults. */
export const PRIOR_FACTOR_MAX_DEFAULT = (1 + ETA_UTILITY_DEFAULT) * (1 + ETA_RETRIEVABILITY_DEFAULT);

export interface ValueParams {
  kappa: number;
  archiveThreshold: number;
  forgetting?: Partial<ForgettingParams>;
  /** Prior modulation η_U on U (MEM-21). */
  etaUtility: number;
  /** Prior modulation η_R on R (MEM-21). */
  etaRetrievability: number;
}

export interface UtilitySource {
  helpful_count?: number | null;
  unhelpful_count?: number | null;
  i0?: number | null;
  importance_score?: number | null;
}

export interface ValueSource extends UtilitySource, StabilitySource {
  last_accessed_at?: string | null;
  created_at?: string | null;
}

export interface DefaultRetrieveOptions {
  /** User pin overrides archive-by-Value (still respects frozen / tombstone). */
  pinned?: boolean;
}

/** Pure defaults. Live κ / θ_arch come from getValueParams(). */
export function defaultValueParams(): ValueParams {
  return {
    kappa: UTILITY_KAPPA_DEFAULT,
    archiveThreshold: ARCHIVE_VALUE_THRESHOLD,
    forgetting: defaultForgettingParams(),
    etaUtility: ETA_UTILITY_DEFAULT,
    etaRetrievability: ETA_RETRIEVABILITY_DEFAULT,
  };
}

export function getValueParams(): ValueParams {
  try {
    const theorem = getTheoremParams();
    return {
      kappa: theorem.utilityKappa,
      archiveThreshold: theorem.archiveValueThreshold,
      forgetting: {
        ...defaultForgettingParams(),
        F: theorem.forgettingF,
        c: theorem.forgettingC,
      },
      etaUtility: theorem.etaUtility,
      etaRetrievability: theorem.etaRetrievability,
    };
  } catch {
    return defaultValueParams();
  }
}

function resolveParams(params?: Partial<ValueParams>): ValueParams {
  const fallback = getValueParams();
  return {
    kappa: params?.kappa ?? fallback.kappa,
    archiveThreshold: params?.archiveThreshold ?? fallback.archiveThreshold,
    forgetting: params?.forgetting ?? fallback.forgetting,
    etaUtility: params?.etaUtility ?? fallback.etaUtility,
    etaRetrievability: params?.etaRetrievability ?? fallback.etaRetrievability,
  };
}

export function resolveEta(eta: number | null | undefined, fallback: number): number {
  const n = Number(eta);
  if (!Number.isFinite(n)) return Math.max(0, fallback);
  return Math.max(0, n);
}

export function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(1, value));
}

export function resolveKappa(kappa: number | null | undefined): number {
  const n = Number(kappa);
  if (!Number.isFinite(n)) return UTILITY_KAPPA_DEFAULT;
  return Math.max(KAPPA_EPSILON, n);
}

export function resolveCount(count: number | null | undefined): number {
  const n = Number(count);
  if (!Number.isFinite(n)) return 0;
  return Math.max(0, n);
}

/** I₀ from the stored prior, then leftover importance, then the schema default. */
export function resolveInitialImportance(source?: UtilitySource | null): number {
  if (source?.i0 != null && Number.isFinite(Number(source.i0))) {
    return clamp01(Number(source.i0));
  }
  if (source?.importance_score != null && Number.isFinite(Number(source.importance_score))) {
    return clamp01(Number(source.importance_score));
  }
  return DEFAULT_INITIAL_IMPORTANCE;
}

/**
 * U(m) = (h + κ I₀) / (h + u + κ), clamped to [0, 1].
 * With h = u = 0 this is the I₀ prior.
 */
export function utility(
  helpful: number,
  unhelpful: number,
  initialImportance: number,
  kappa: number = UTILITY_KAPPA_DEFAULT,
): number {
  const h = resolveCount(helpful);
  const u = resolveCount(unhelpful);
  const i0 = clamp01(initialImportance);
  const k = resolveKappa(kappa);
  const denom = h + u + k;
  if (!(denom > 0)) return 0;
  return clamp01((h + k * i0) / denom);
}

export function utilityFromSource(source?: UtilitySource | null, params?: Partial<ValueParams>): number {
  const p = resolveParams(params);
  return utility(
    source?.helpful_count ?? 0,
    source?.unhelpful_count ?? 0,
    resolveInitialImportance(source),
    p.kappa,
  );
}

export function lastAccessAt(source?: ValueSource | null): string | null {
  const last = source?.last_accessed_at;
  if (last != null && String(last).length > 0) return String(last);
  const created = source?.created_at;
  if (created != null && String(created).length > 0) return String(created);
  return null;
}

/** Value(m, t) = R(t, S) · U(m). Missing access time is treated as t = 0 (R = 1). */
export function memoryValue(
  tDays: number,
  stability: number,
  u: number,
  params?: Partial<ValueParams>,
): number {
  const p = resolveParams(params);
  const r = retrievability(tDays, stability, p.forgetting);
  return clamp01(r * clamp01(u));
}

export function retrievabilityFromSource(
  source?: ValueSource | null,
  params?: Partial<ValueParams>,
  nowMs: number = Date.now(),
): number {
  const p = resolveParams(params);
  const accessed = lastAccessAt(source);
  const tDays = accessed ? daysSince(accessed, nowMs) : 0;
  return retrievability(tDays, resolveStability(source?.stability, source?.category), p.forgetting);
}

export function memoryValueFromSource(
  source?: ValueSource | null,
  params?: Partial<ValueParams>,
  nowMs: number = Date.now(),
): number {
  const p = resolveParams(params);
  return clamp01(retrievabilityFromSource(source, p, nowMs) * utilityFromSource(source, p));
}

/**
 * Single prior term 1 + η · prior, prior clamped to [0, 1].
 * η < 0 is treated as 0 so a prior cannot invert relevance.
 */
export function priorFactor(eta: number, prior: number): number {
  return 1 + resolveEta(eta, 0) * clamp01(prior);
}

/**
 * (1 + η_U U) · (1 + η_R R), clamped to [1, (1+η_U)(1+η_R)].
 * At theorem defaults that interval is [1, 1.95].
 */
export function priorModulation(
  U: number,
  R: number,
  etaU: number = ETA_UTILITY_DEFAULT,
  etaR: number = ETA_RETRIEVABILITY_DEFAULT,
): number {
  const eu = resolveEta(etaU, ETA_UTILITY_DEFAULT);
  const er = resolveEta(etaR, ETA_RETRIEVABILITY_DEFAULT);
  const raw = priorFactor(eu, U) * priorFactor(er, R);
  const cap = priorFactor(eu, 1) * priorFactor(er, 1);
  if (!Number.isFinite(raw)) return PRIOR_FACTOR_MIN;
  return Math.max(PRIOR_FACTOR_MIN, Math.min(cap, raw));
}

/**
 * score = rel · (1 + η_U U) · (1 + η_R R).
 * rel ≤ 0 stays 0 — priors cannot resurrect a miss.
 */
export function modulateRelevance(
  rel: number,
  U: number,
  R: number,
  etaU: number = ETA_UTILITY_DEFAULT,
  etaR: number = ETA_RETRIEVABILITY_DEFAULT,
): number {
  if (!Number.isFinite(rel) || rel <= 0) return 0;
  return rel * priorModulation(U, R, etaU, etaR);
}

export function modulateRelevanceFromSource(
  rel: number,
  source?: ValueSource | null,
  params?: Partial<ValueParams>,
  nowMs: number = Date.now(),
): number {
  const p = resolveParams(params);
  return modulateRelevance(
    rel,
    utilityFromSource(source, p),
    retrievabilityFromSource(source, p, nowMs),
    p.etaUtility,
    p.etaRetrievability,
  );
}

/** Archive (drop from default retrieve) when Value < θ_arch. Never DELETE. */
export function shouldArchiveByValue(
  source?: ValueSource | null,
  params?: Partial<ValueParams>,
  nowMs: number = Date.now(),
): boolean {
  const p = resolveParams(params);
  const threshold = Number.isFinite(Number(p.archiveThreshold))
    ? Number(p.archiveThreshold)
    : ARCHIVE_VALUE_THRESHOLD;
  return memoryValueFromSource(source, p, nowMs) < threshold;
}

export function isDefaultRetrieveValue(
  source?: ValueSource | null,
  options?: DefaultRetrieveOptions,
  params?: Partial<ValueParams>,
  nowMs: number = Date.now(),
): boolean {
  // FIX-31: a low Value puts a memory in the Frozen tier and lowers its rank
  // through U and R. It does not take it out of retrieval: only the user's
  // archive and an erase do that. Kept as a function for its callers.
  void source;
  void options;
  void params;
  void nowMs;
  return true;
}

export const Value = {
  UTILITY_KAPPA_DEFAULT,
  ARCHIVE_VALUE_THRESHOLD,
  ETA_UTILITY_DEFAULT,
  ETA_RETRIEVABILITY_DEFAULT,
  PRIOR_FACTOR_MIN,
  PRIOR_FACTOR_MAX_DEFAULT,
  defaultValueParams,
  getValueParams,
  clamp01,
  resolveKappa,
  resolveCount,
  resolveEta,
  resolveInitialImportance,
  utility,
  utilityFromSource,
  lastAccessAt,
  retrievabilityFromSource,
  memoryValue,
  memoryValueFromSource,
  priorFactor,
  priorModulation,
  modulateRelevance,
  modulateRelevanceFromSource,
  shouldArchiveByValue,
  isDefaultRetrieveValue,
};
