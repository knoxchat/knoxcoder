/**
 * SleepConsolidation — φ₇ on schedule and idle (MEM-74).
 *
 * Order: dedup → reconcile / contradiction scan → tree (lazy summary text)
 * → lexical index refresh → archive Value < θ_arch → refit.
 * NREM/REM stay sleep sub-steps (replay, compress, distill, graph). They must
 * not DELETE. Frozen is archive; Tombstone is only forget/TTL/privacy.
 *
 * NREM Phase 1: Replay recently accessed hot leaves (count only; no I/S write)
 * NREM Phase 2: R/Value tiers (MEM-15; no tombstone, no leftover I write)
 * NREM Phase 3: Compress cold-tier memories
 * REM Phase: Episodic-to-semantic distillation
 * Post-sleep: Graph strengthening
 * φ₇: Refit channel weights, isotonic θ, ✓ parameters
 */

import { BrainStore } from "./BrainStore.js";
import { GRAPH_COMMON_NOUN_DENYLIST, isCommonNounEntityName } from "./GraphRetrieval.js";
import {
  CALIBRATED_THETA_DEFAULT,
  computeAttributionRefit,
  emptyChannelWeights,
  loadAttributionRefit,
  type AttributionRefitResult,
} from "./memoryOutcomes.js";
import { refitCalibration, type CalibrationRefitResult } from "./calibration.js";
import { runRefit, type RefitRunResult } from "./refit.js";
import { contentWords } from "./RetrievalQuery.js";
import { recomputeMemoryTiers } from "./store/tiers.js";
import { forBindChunks, sqlPlaceholders } from "./store/sqlChunks.js";
import { checkStoreInvariants, type StoreInvariantReport } from "./invariants.js";
import { normalizeSrc, trustValue } from "./provenance.js";
import type {
  ConsolidationResult,
  SleepSubPhaseCounts,
} from "./types.js";

export type SleepCycleTrigger = "timer" | "idle" | "manual";

export interface SleepCycleOptions {
  trigger?: SleepCycleTrigger;
  sessionId?: string;
}

export interface SleepCycleResult extends ConsolidationResult {
  replayed: number;
  strengthened: number;
  distilled: number;
  edges_strengthened: number;
  compressed: number;
  /** MEM-74: near-duplicates merged this cycle. */
  deduped: number;
  /** MEM-74: contradictions superseded this cycle. */
  contradictions: number;
  /** MEM-74: forests whose lazy summary text was refreshed. */
  tree_refreshed: number;
  trigger: SleepCycleTrigger;
  scope: string | null;
  /** Breakdown of each sleep sub-phase (IMP-06). */
  sub_phases: SleepSubPhaseCounts;
  /** φ₇ attribution refit of w_s and calibrated θ (MEM-18). */
  refit?: AttributionRefitResult;
  /** MEM-61: isotonic fits written this cycle. */
  calibration?: CalibrationRefitResult;
  /** MEM-62: guarded parameter refit report. */
  param_refit?: RefitRunResult;
  /** Reachability ∧ Losslessness ∧ Freshness ∧ Erasure after this cycle. */
  invariants?: StoreInvariantReport;
}

/** Work that runs after each sleep cycle (MC-40). Hooks must not throw into the cycle; failures are logged. */
export type SleepCycleHook = (result: SleepCycleResult) => Promise<void>;
const cycleHooks = new Map<string, SleepCycleHook>();

/** Register (or replace) a post-cycle hook by name. Returns an unregister function. */
export function registerSleepCycleHook(name: string, hook: SleepCycleHook): () => void {
  cycleHooks.set(name, hook);
  return () => {
    if (cycleHooks.get(name) === hook) cycleHooks.delete(name);
  };
}

interface ReconcileRow {
  id: number;
  category: string;
  title: string;
  content: string;
  keywords: string | null;
  source_session_id: string | null;
  scope_key: string | null;
  src: string | null;
  pinned: boolean;
}

export class SleepConsolidation {

  /**
   * Run a full sleep consolidation cycle.
   * This enhances the basic hot→warm→cold tiering with brain-like phases.
   */
  static async runCycle(options: SleepCycleOptions = {}): Promise<SleepCycleResult> {
    const trigger = options.trigger ?? "manual";
    const result: SleepCycleResult = {
      promoted: 0,
      demoted: 0,
      pruned: 0,
      summaries_created: 0,
      replayed: 0,
      strengthened: 0,
      distilled: 0,
      edges_strengthened: 0,
      compressed: 0,
      deduped: 0,
      contradictions: 0,
      tree_refreshed: 0,
      trigger,
      scope: options.sessionId ?? null,
      sub_phases: {
        nrem_replay: 0,
        nrem_decay_demoted: 0,
        nrem_decay_pruned: 0,
        nrem_compress: 0,
        rem_distill: 0,
        graph_strengthen: 0,
        promote: 0,
        refit: 0,
      },
    };

    await BrainStore.auditLog("sleep:start", "sleep", options.sessionId ?? null, {
      trigger,
      order: "dedup,reconcile,tree,index,archive,refit",
    }).catch(() => {});

    // FIX-20: a TTL is a retention promise. Expired rows were only hidden at
    // read time and erased by a manual heal; a full cycle erases them.
    if (!options.sessionId) {
      try {
        const { forgetExpiredTtl } = await import("./store/erasure.js");
        const expired = await forgetExpiredTtl();
        if (expired > 0) {
          await BrainStore.auditLog("sleep:ttl", "sleep", null, { expired }).catch(() => {});
        }
      } catch (error) {
        console.warn("[Sleep] TTL expiry failed:", error instanceof Error ? error.message : error);
      }
    }

    // FIX-27: rows written before identifier parts were indexed get them now, a batch per cycle.
    try {
      const { backfillLexExtra } = await import("./store/lexBackfill.js");
      await backfillLexExtra(await BrainStore.get());
    } catch {
      // The next cycle continues.
    }

    // NEW-04: read what idle conversations said that lasts. A session-scoped
    // cycle is that session's idle timer; a full cycle picks up conversations
    // whose timer never fired.
    try {
      const cfg = BrainStore.getConfig();
      if (cfg.enable_knowledge_extraction && cfg.extract_on_idle !== false && cfg.llm_post_action_memory_enabled !== false) {
        const { extractSession, extractIdleSessions } = await import("./sessionExtract.js");
        const db = await BrainStore.get();
        const extracted = options.sessionId
          ? await extractSession(db, options.sessionId)
          : await extractIdleSessions(db, cfg.consolidate_active_session_minutes ?? 30);
        if (extracted.turns > 0) {
          await BrainStore.auditLog("sleep:extract", "sleep", options.sessionId ?? null, { ...extracted }).catch(() => {});
        }
      }
    } catch (error) {
      console.warn("[Sleep] Extraction failed:", error instanceof Error ? error.message : error);
    }

    // NEW-12: links learned from the helpful citations logged since the last cycle.
    try {
      const { learnAssociations } = await import("./associations.js");
      const linked = await learnAssociations(await BrainStore.get());
      if (linked > 0) {
        await BrainStore.auditLog("sleep:associate", "sleep", options.sessionId ?? null, { links: linked }).catch(() => {});
      }
    } catch {
      // The next cycle continues.
    }

    // NEW-12: expansion terms for a few long-term memories (full cycles only).
    if (!options.sessionId) {
      try {
        const { expandMemories } = await import("./expansion.js");
        const expanded = await expandMemories(await BrainStore.get());
        if (expanded > 0) {
          await BrainStore.auditLog("sleep:expand", "sleep", null, { expanded }).catch(() => {});
        }
      } catch {
        // The next cycle continues.
      }
    }

    // φ₇.1 dedup near-duplicates (MERGE). Never DELETE.
    result.deduped = await SleepConsolidation.dedupNearDuplicates(options.sessionId);
    await BrainStore.auditLog("sleep:dedup", "sleep", options.sessionId ?? null, {
      deduped: result.deduped,
    }).catch(() => {});

    // φ₇.2 reconcile / contradiction scan (SUPERSEDE valid_to). Never DELETE.
    result.contradictions = await SleepConsolidation.scanContradictions(options.sessionId);
    await BrainStore.auditLog("sleep:reconcile", "sleep", options.sessionId ?? null, {
      contradictions: result.contradictions,
    }).catch(() => {});

    // φ₇.3 tree: ingest unlinked leaves + lazy summary text (MEM-53 / MEM-74).
    result.tree_refreshed = await SleepConsolidation.refreshTree(options.sessionId);
    await BrainStore.auditLog("sleep:tree", "sleep", options.sessionId ?? null, {
      tree_refreshed: result.tree_refreshed,
    }).catch(() => {});

    // φ₇.4 lexical index refresh (live FTS + Frozen segment).
    await SleepConsolidation.refreshLexicalIndex();
    await BrainStore.auditLog("sleep:index", "sleep", options.sessionId ?? null, {
      ok: true,
    }).catch(() => {});

    // NREM-1 replay (count only).
    result.replayed = await SleepConsolidation.nremReplay();
    result.sub_phases.nrem_replay = result.replayed;

    // φ₇.5 archive Value < θ_arch (Frozen, not tombstone).
    const decayResult = await SleepConsolidation.nremDecay();
    result.demoted = decayResult.demoted;
    result.pruned = 0;
    result.promoted = decayResult.promoted;
    result.sub_phases.nrem_decay_demoted = decayResult.demoted;
    result.sub_phases.nrem_decay_pruned = 0;
    await BrainStore.auditLog("sleep:archive", "sleep", options.sessionId ?? null, {
      demoted: result.demoted,
      promoted: result.promoted,
    }).catch(() => {});

    // NREM-3 / Frozen pointers. Originals stay.
    result.compressed = await SleepConsolidation.nremCompress();
    result.sub_phases.nrem_compress = result.compressed;

    // REM distill.
    result.distilled = await SleepConsolidation.remDistill();
    result.sub_phases.rem_distill = result.distilled;

    result.edges_strengthened = await SleepConsolidation.strengthenGraph();
    result.sub_phases.graph_strengthen = result.edges_strengthened;

    result.sub_phases.promote = result.promoted;

    // φ₇.6 refit.
    result.refit = await SleepConsolidation.refitAttributionPriors();
    result.sub_phases.refit = result.refit?.rows ?? 0;

    // MEM-59: finish queued ablation probes (opt-in, budgeted) so their rows
    // are in the log before the calibration and parameter refits read it.
    await SleepConsolidation.drainAblations();

    // MEM-61: isotonic fit of score -> P(helpful), IPW-weighted, per scope + global.
    result.calibration = await SleepConsolidation.refitCalibrationFits();

    // MEM-62: bounded, guarded refit of the ✓ parameters.
    result.param_refit = await SleepConsolidation.refitParameters();

    for (const [name, hook] of cycleHooks) {
      try {
        await hook(result);
      } catch (error) {
        console.warn(`[Sleep] Hook "${name}" failed:`, error instanceof Error ? error.message : error);
      }
    }

    // FIX-21: the schedule survives a restart. Only a full cycle counts.
    if (!options.sessionId) {
      await SleepConsolidation.recordFullCycle().catch(() => {});
    }

    try {
      result.invariants = await checkStoreInvariants({ audit: true });
    } catch (error) {
      console.warn("[Sleep] Invariant check failed:", error instanceof Error ? error.message : error);
    }

    return result;
  }

  // ── Schedule (FIX-21) ──────────────────────────────────────────────────────

  static readonly LAST_FULL_CYCLE_KEY = "sleep_last_full_cycle_at";

  private static async recordFullCycle(nowMs: number = Date.now()): Promise<void> {
    const db = await BrainStore.get();
    await db.run(
      `INSERT INTO brain_config (key, value, updated_at) VALUES (?, ?, datetime('now'))
       ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')`,
      [SleepConsolidation.LAST_FULL_CYCLE_KEY, String(nowMs)],
    );
  }

  /** When the last full cycle finished (epoch ms), or null if none is on record. */
  static async lastFullCycleAt(): Promise<number | null> {
    try {
      const db = await BrainStore.get();
      const row = (await db.get("SELECT value FROM brain_config WHERE key = ?", [
        SleepConsolidation.LAST_FULL_CYCLE_KEY,
      ])) as { value?: string } | undefined;
      const at = Number(row?.value);
      return Number.isFinite(at) && at > 0 ? at : null;
    } catch {
      return null;
    }
  }

  // ── φ₇.1 Dedup ─────────────────────────────────────────────────────────────

  /**
   * MERGE near-duplicates in the same scope. Closes valid_to on the extra
   * row; never DELETEs. Sleep archives by Value; forget is a separate path.
   */
  private static async dedupNearDuplicates(sessionId?: string): Promise<number> {
    try {
      const { markSuperseded } = await import("./memoryOutcomes.js");
      const db = await BrainStore.get();
      const rows = await SleepConsolidation.reconcileWindow(sessionId);
      const byId = new Map(rows.map((r) => [r.id, r]));
      let merged = 0;
      const closed = new Set<number>();
      for (const row of rows) {
        if (closed.has(row.id)) continue;
        const dups = await BrainStore.findDuplicates(
          row.title,
          row.keywords ?? "",
          row.category as never,
          { scopeKey: row.scope_key ?? "" },
        );
        for (const dup of dups) {
          if (dup.id === row.id || closed.has(dup.id) || closed.has(row.id)) continue;
          if (dup.similarity < 0.85) continue;
          const other = byId.get(dup.id) ?? (await SleepConsolidation.reconcileRow(dup.id));
          if (!other) continue;
          // Keep the more trusted statement; between equals keep the older row
          // (it carries the outcomes). A pinned row is never the one closed.
          const [keep, drop] = SleepConsolidation.pickSurvivor(row, other);
          if (drop.pinned) continue;
          await markSuperseded(db, drop.id, keep.id, "duplicate");
          closed.add(drop.id);
          merged++;
        }
      }
      return merged;
    } catch {
      return 0;
    }
  }

  /**
   * Close valid_to on a live fact that contradicts a later one in the same
   * category and scope. SUPERSEDE, not DELETE: the link is recorded, so the
   * closure can be explained and undone.
   */
  private static async scanContradictions(sessionId?: string): Promise<number> {
    try {
      const { CONTRADICTION_CATEGORIES, conflictsWith, markSuperseded, SUPERSESSION_REASON_CONTRADICTS } =
        await import("./memoryOutcomes.js");
      const { canSupersede } = await import("./provenance.js");
      const { isUserGlobalCategory } = await import("./userGlobal.js");
      const { activeChecker, pairStatus, recordPair, CHECKS_PER_RUN, CONFLICT_CONFIDENCE_MIN } =
        await import("./contradictionCheck.js");
      const checker = activeChecker();
      let checks = 0;
      const db = await BrainStore.get();
      const rows = await SleepConsolidation.reconcileWindow(sessionId);
      let n = 0;
      for (let i = 0; i < rows.length; i++) {
        const older = rows[i];
        if (!CONTRADICTION_CATEGORIES.has(older.category as never) || older.pinned) continue;
        for (let j = i + 1; j < rows.length; j++) {
          const newer = rows[j];
          if (older.category !== newer.category) continue;
          if (!isUserGlobalCategory(older.category) && (older.scope_key ?? "") !== (newer.scope_key ?? "")) continue;
          if (!conflictsWith(newer, older)) continue;
          if (!canSupersede(newer.src as never, older.src as never)) continue;

          // NEW-06: term overlap only flags the pair. A model says whether the
          // two can both be true before the older one is closed.
          const known = await pairStatus(db, older.id, newer.id);
          if (known === "compatible" || known === "pending") continue;
          if (checker) {
            // Over this run's budget: both stay valid and the pair waits.
            if (checks >= CHECKS_PER_RUN) continue;
            checks++;
            let opinion = null;
            try {
              opinion = await checker(older, newer);
            } catch {
              opinion = null;
            }
            if (opinion) {
              const sure = opinion.confidence >= CONFLICT_CONFIDENCE_MIN;
              if (!(sure && opinion.verdict === "conflict")) {
                await recordPair(db, older.id, newer.id, opinion, sure && opinion.verdict === "compatible" ? "compatible" : "pending");
                continue;
              }
              await recordPair(db, older.id, newer.id, opinion, "resolved");
            }
            // No opinion (no model, rate limit, provider down): the lexical decision stands.
          }
          await markSuperseded(db, older.id, newer.id, SUPERSESSION_REASON_CONTRADICTS);
          n++;
          break;
        }
      }
      return n;
    } catch {
      return 0;
    }
  }

  /**
   * The valid facts one reconcile pass looks at, oldest first. Without a
   * session that is the newest 400: new duplicates and contradictions involve
   * a recent row, and the oldest 400 (FIX-16) never change.
   */
  private static async reconcileWindow(sessionId?: string): Promise<ReconcileRow[]> {
    const db = await BrainStore.get();
    const cols = `id, category, title, content, keywords, source_session_id, scope_key, src,
      EXISTS (SELECT 1 FROM brain_tags t WHERE t.memory_type = 'semantic' AND t.memory_id = brain_semantic.id AND t.tag = 'pinned') AS pinned`;
    const live = `tombstoned_at IS NULL AND valid_to IS NULL
      AND id NOT IN (SELECT old_id FROM brain_memory_supersessions)`;
    const rows = (await db.all(
      sessionId
        ? `SELECT ${cols} FROM brain_semantic WHERE ${live} AND source_session_id = ? ORDER BY id ASC`
        : `SELECT * FROM (SELECT ${cols} FROM brain_semantic WHERE ${live} ORDER BY id DESC LIMIT 400) ORDER BY id ASC`,
      sessionId ? [sessionId] : [],
    )) as ReconcileRow[];
    return rows.map((r) => ({ ...r, pinned: Boolean(r.pinned) }));
  }

  private static async reconcileRow(id: number): Promise<ReconcileRow | undefined> {
    const db = await BrainStore.get();
    const row = (await db.get(
      `SELECT id, category, title, content, keywords, source_session_id, scope_key, src,
        EXISTS (SELECT 1 FROM brain_tags t WHERE t.memory_type = 'semantic' AND t.memory_id = brain_semantic.id AND t.tag = 'pinned') AS pinned
       FROM brain_semantic WHERE id = ? AND tombstoned_at IS NULL AND valid_to IS NULL`,
      [id],
    )) as ReconcileRow | undefined;
    return row ? { ...row, pinned: Boolean(row.pinned) } : undefined;
  }

  private static pickSurvivor(a: ReconcileRow, b: ReconcileRow): [ReconcileRow, ReconcileRow] {
    const ta = trustValue(normalizeSrc(a.src as never));
    const tb = trustValue(normalizeSrc(b.src as never));
    if (a.pinned !== b.pinned) return a.pinned ? [a, b] : [b, a];
    if (ta !== tb) return ta > tb ? [a, b] : [b, a];
    return a.id < b.id ? [a, b] : [b, a];
  }

  private static async refreshTree(sessionId?: string): Promise<number> {
    try {
      const { ingestSessionLeaves, refreshLazySummaryText } = await import("./SummaryTree.js");
      if (sessionId) {
        await ingestSessionLeaves(sessionId);
        return refreshLazySummaryText(sessionId);
      }
      const db = await BrainStore.get();
      const sessions = (await db.all(
        `SELECT id FROM brain_sessions ORDER BY updated_at DESC LIMIT 20`,
      )) as Array<{ id: string }>;
      for (const s of sessions) {
        await ingestSessionLeaves(s.id);
      }
      return refreshLazySummaryText();
    } catch {
      return 0;
    }
  }

  private static async refreshLexicalIndex(): Promise<void> {
    try {
      const db = await BrainStore.get();
      const { RetrievalFusion } = await import("./RetrievalFusion.js");
      await RetrievalFusion.rebuildFts5(db);
      const { syncFrozenSegment } = await import("./store/frozenSegment.js");
      await syncFrozenSegment(db);
    } catch {
      // Index refresh is best-effort; next heal can rebuild.
    }
  }

  // ── NREM Phase 1: Replay ────────────────────────────────────────────────────

  /**
   * NREM replay: count recently accessed hot leaves. Strength changes only
   * come from attribution (MEM-14 / MEM-16). Sleep must not rewrite leftover I.
   */
  private static async nremReplay(): Promise<number> {
    const db = await BrainStore.get();
    const row = (await db.get(
      `SELECT (
         (SELECT COUNT(*) FROM brain_semantic
           WHERE tombstoned_at IS NULL AND tier = 'hot'
             AND last_accessed_at > datetime('now', '-1 day')
             AND (salience > 0.6 OR importance_score >= 0.7))
         +
         (SELECT COUNT(*) FROM brain_episodic
           WHERE tombstoned_at IS NULL AND tier = 'hot'
             AND salience > 0.7
             AND created_at > datetime('now', '-2 days'))
       ) AS n`,
    )) as { n: number } | undefined;
    return Number(row?.n ?? 0);
  }

  // ── NREM Phase 2: Decay ────────────────────────────────────────────────────

  /**
   * Assign tiers from R and Value (MEM-15). Frozen is archive (skip retrieve).
   * Tombstone is only forget/TTL/privacy. Leftover I(m,t) is not written.
   */
  private static async nremDecay(): Promise<{ demoted: number; pruned: number; promoted: number }> {
    const tiers = await recomputeMemoryTiers();
    return { demoted: tiers.demoted, pruned: 0, promoted: tiers.promoted };
  }

  // ── NREM Phase 3: Compress ─────────────────────────────────────────────────

  /**
   * Write summary-tree pointers for cold and Frozen leaves. Originals stay intact.
   */
  private static async nremCompress(): Promise<number> {
    let n = 0;
    try {
      n += await BrainStore.compressColdTier();
    } catch {
      // Pointer writes are best-effort.
    }
    try {
      n += await BrainStore.compressFrozenSegment();
    } catch {
      // Frozen pointers are additive.
    }
    return n;
  }

  // ── REM Phase: Episodic-to-Semantic Distillation ───────────────────────────

  /**
   * REL-15: cluster episodic by topic (or session if untagged), never by a
   * single global keyword. Distilled rows keep topic_id + source_session_id.
   * Common-noun keywords are skipped (REL-11 denylist).
   */
  static async remDistill(): Promise<number> {
    const db = await BrainStore.get();
    let distilled = 0;

    const sessions = await db.all(
      `SELECT DISTINCT session_id FROM brain_episodic
       WHERE tier IN ('warm', 'cold')
       AND created_at > datetime('now', '-30 days')
       LIMIT 20`,
    );

    if (sessions.length < 2) return 0;

    type Cluster = {
      topicId: number | null;
      sessionIds: string[];
      keywordSessions: Map<string, string[]>;
    };
    const clusters = new Map<string, Cluster>();

    for (const s of sessions) {
      const sid = (s as { session_id: string }).session_id;
      const topic = await BrainStore.getLatestSessionTopic(sid);
      const key = SleepConsolidation.distillClusterKey(sid, topic);
      let cluster = clusters.get(key);
      if (!cluster) {
        cluster = {
          topicId: topic?.id ?? null,
          sessionIds: [],
          keywordSessions: new Map(),
        };
        clusters.set(key, cluster);
      }
      cluster.sessionIds.push(sid);

      const messages = await db.all(
        `SELECT content, importance_score FROM brain_episodic
         WHERE session_id = ? AND role IN ('user', 'assistant')
           AND tombstoned_at IS NULL
         ORDER BY importance_score DESC LIMIT 30`,
        [sid],
      );

      const kwFreq = new Map<string, number>();
      for (const m of messages) {
        const words = SleepConsolidation.extractKeywords((m as { content: string }).content);
        for (const w of words) {
          kwFreq.set(w, (kwFreq.get(w) ?? 0) + 1);
        }
      }
      for (const [kw, freq] of kwFreq) {
        if (freq < 2) continue;
        const list = cluster.keywordSessions.get(kw) ?? [];
        list.push(sid);
        cluster.keywordSessions.set(kw, list);
      }
    }

    for (const cluster of clusters.values()) {
      const stable = Array.from(cluster.keywordSessions.entries())
        .filter(([, sids]) => sids.length >= 3)
        .sort((a, b) => b[1].length - a[1].length)
        .slice(0, 10);

      for (const [keyword, sids] of stable) {
        const existing = await db.get(
          `SELECT id FROM brain_semantic
           WHERE LOWER(keywords) LIKE ? AND category = 'insight'
           AND (topic_id IS ? OR (topic_id IS NULL AND ? IS NULL))`,
          [`%${keyword}%`, cluster.topicId, cluster.topicId],
        );
        if (existing) continue;

        const representative: string[] = [];
        const sourceRefs: Array<{ type: "episodic"; id: number; text: string }> = [];
        for (const sid of sids) {
          const topMsgs = await db.all(
            `SELECT id, content FROM brain_episodic
             WHERE session_id = ? AND LOWER(content) LIKE ?
               AND tombstoned_at IS NULL
             ORDER BY importance_score DESC LIMIT 5`,
            [sid, `%${keyword}%`],
          );
          for (const msg of topMsgs as { id: number; content: string }[]) {
            sourceRefs.push({ type: "episodic", id: msg.id, text: msg.content });
            if (representative.length < 3) {
              representative.push(msg.content.substring(0, 200));
            }
          }
        }
        if (representative.length < 2) continue;

        const title = `Recurring pattern: ${keyword}`;
        const content = `This topic appears across ${sids.length} conversation sessions. Key references:\n${representative.map((r, i) => `  ${i + 1}. ${r}`).join("\n")}`;

        const insightId = await BrainStore.storeSemantic({
          category: "insight",
          title,
          content,
          keywords: keyword,
          importance: 0.6 + Math.min(sids.length * 0.05, 0.3),
          session_id: sids[0],
          topic_id: cluster.topicId,
          summary_of: sourceRefs,
        });
        await BrainStore.writeSummaryPointer({
          text: content,
          sources: sourceRefs,
        });
        // NEW-02: the insight quotes these turns; it is derived from them.
        if (insightId) {
          const { addDerivation } = await import("./store/derivation.js");
          await addDerivation(db, insightId, sourceRefs.map((s) => ({ type: "episodic" as const, id: s.id }))).catch(() => 0);
        }
        if (insightId && sourceRefs.length > 0) {
          const ids = [...new Set(sourceRefs.map((s) => s.id))];
          await forBindChunks(ids, 1, async (chunk) => {
            await db.run(
              `UPDATE brain_episodic SET parent_id = ? WHERE id IN (${sqlPlaceholders(chunk.length)}) AND parent_id IS NULL`,
              [insightId, ...chunk],
            );
          });
        }
        distilled++;
      }
    }

    return distilled;
  }

  /** Same topic label+keywords cluster together; untagged sessions never merge. */
  private static distillClusterKey(
    sessionId: string,
    topic: { topic: string; keywords: string } | null,
  ): string {
    if (!topic) return `session:${sessionId}`;
    const label = topic.topic.trim().toLowerCase().replace(/\s+/g, " ");
    const kws = topic.keywords
      .split(",")
      .map((k) => k.trim().toLowerCase())
      .filter(Boolean)
      .sort()
      .join(",");
    return `topic:${label}|${kws}`;
  }

  // ── Post-Sleep: Graph Strengthening ────────────────────────────────────────

  /**
   * Strengthen knowledge graph edges between entities that frequently co-occur.
   * This models synaptic strengthening during sleep.
   */
  private static async strengthenGraph(): Promise<number> {
    const db = await BrainStore.get();

    // Boost edges that connect frequently-mentioned entities
    const result = await db.run(
      `UPDATE brain_graph_edges
       SET weight = MIN(1.0, weight + 0.05)
       WHERE id IN (
         SELECT e.id FROM brain_graph_edges e
         JOIN brain_entities src ON e.source_entity_id = src.id
         JOIN brain_entities tgt ON e.target_entity_id = tgt.id
         WHERE src.mention_count >= 5 AND tgt.mention_count >= 5
         AND e.weight < 0.95
       )`,
    );

    // Decay edges between rarely-mentioned entities
    await db.run(
      `UPDATE brain_graph_edges
       SET weight = MAX(0.1, weight - 0.02)
       WHERE id IN (
         SELECT e.id FROM brain_graph_edges e
         JOIN brain_entities src ON e.source_entity_id = src.id
         JOIN brain_entities tgt ON e.target_entity_id = tgt.id
         WHERE src.mention_count <= 1 AND tgt.mention_count <= 1
         AND e.weight > 0.15
       )`,
    );

    return result.changes ?? 0;
  }

  // ── φ₇: Refit w_s and θ ────────────────────────────────────────────────────

  /**
   * Increment the winning channel's w_s from cited+helpful vs unhelpful.
   * Track θ as the running P(helpful | injected) in `calibrated_theta` (diagnostic;
   * MEM-61 replaced the live cut with an isotonic fit).
   */
  private static async refitAttributionPriors(): Promise<AttributionRefitResult> {
    const empty = computeAttributionRefit([], {
      theta: CALIBRATED_THETA_DEFAULT,
      weights: emptyChannelWeights(),
    });
    try {
      const db = await BrainStore.get();
      const cfg = BrainStore.getConfig();
      const result = await loadAttributionRefit(db, {
        theta: cfg.calibrated_theta,
        weights: {
          lexical: cfg.w_lexical,
          ripgrep: cfg.w_ripgrep,
          graph: cfg.w_graph,
          tree: cfg.w_tree,
        },
      });
      if (result.channel_updated) {
        await BrainStore.saveConfig("w_lexical", String(result.channel_weights.lexical));
        await BrainStore.saveConfig("w_ripgrep", String(result.channel_weights.ripgrep));
        await BrainStore.saveConfig("w_graph", String(result.channel_weights.graph));
        await BrainStore.saveConfig("w_tree", String(result.channel_weights.tree));
      }
      if (result.theta_updated) {
        // Diagnostic only (running P(helpful)). The live cut is the isotonic fit
        // (MEM-61); `retrieval_threshold` is θ in P̂ ≥ θ and only MEM-62 refits it.
        await BrainStore.saveConfig("calibrated_theta", String(result.theta));
      }
      await BrainStore.auditLog("refit", "sleep", null, {
        calibration_n: result.calibration_n,
        helpful_rate: result.helpful_rate,
        theta: result.theta,
        theta_updated: result.theta_updated,
        channel_weights: result.channel_weights,
        channel_updated: result.channel_updated,
      }).catch(() => {});
      return result;
    } catch (error) {
      console.warn("[Sleep] Attribution refit failed:", error instanceof Error ? error.message : error);
      return empty;
    }
  }

  private static async drainAblations(): Promise<void> {
    try {
      if (!BrainStore.getConfig().ablation_enabled) return;
      const { drainAblationQueue } = await import("./ablation.js");
      await drainAblationQueue();
    } catch (error) {
      console.warn("[Sleep] Ablation drain failed:", error instanceof Error ? error.message : error);
    }
  }

  private static async refitCalibrationFits(): Promise<CalibrationRefitResult | undefined> {
    try {
      const db = await BrainStore.get();
      const result = await refitCalibration(db);
      await BrainStore.auditLog("refit", "calibration", null, {
        samples: result.samples,
        global_n: result.global_n,
        scopes: result.scopes.length,
      }).catch(() => {});
      return result;
    } catch (error) {
      console.warn("[Sleep] Calibration refit failed:", error instanceof Error ? error.message : error);
      return undefined;
    }
  }

  private static async refitParameters(): Promise<RefitRunResult | undefined> {
    try {
      const db = await BrainStore.get();
      const result = await runRefit(db, {
        getConfig: () => BrainStore.getConfig() as unknown as Record<string, unknown>,
        saveConfig: (key, value) => BrainStore.saveConfig(key as never, value),
        auditLog: (action, kind, id, details) => BrainStore.auditLog(action, kind, id, details),
      });
      return result;
    } catch (error) {
      console.warn("[Sleep] Parameter refit failed:", error instanceof Error ? error.message : error);
      return undefined;
    }
  }

  // ── Post-Sleep: Promote High-Value ─────────────────────────────────────────

  // ── Helpers ────────────────────────────────────────────────────────────────

  private static extractKeywords(text: string): string[] {
    return contentWords(text).filter(
      (w) => w.length > 3 && !GRAPH_COMMON_NOUN_DENYLIST.has(w) && !isCommonNounEntityName(w),
    );
  }
}
