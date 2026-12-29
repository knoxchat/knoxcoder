/**
 * MemoryPipeline — Unified 8-phase Knox-MS memory cycle orchestrator (local-only).
 *
 * Live pre-turn order (MEM-31 / boxed O(x)):
 *   S → T → A → P → H → B_g → B_s
 *   O(x) = B_s(B_g(H(P(A(T(S(x)))))))
 *
 * NeuralArchitecture.processPreTurn delegates here — one path.
 *
 * Phases (φ₁–φ₈):
 *   1. sensory_input      — S capture
 *   2. encoding           — S sanitize + normalize
 *   3. working_memory     — T filter → A weight → P plan
 *   4. consolidation      — H extract (post-turn)
 *   5. long_term_storage  — H persist (post-turn)
 *   6. retrieval          — H fusion search
 *   7. sleep_consolidation — background tiering (on-demand)
 *   8. output_generation  — B_g procedures then B_s assemble
 *
 * Cycle invariant (MEM-32): Budget ∧ Reachability ∧ Losslessness.
 */

import { getMemoryConfig, getModeSettings } from "./memoryConfigAccess.js";
import { countMemoryTokens, memoryWindowBuildFields, resolveMemoryWindow } from "./window.js";
import { resolveRetrievalQuery } from "./RetrievalQuery.js";
import { BrainStore } from "./BrainStore.js";
import { SleepConsolidation } from "./SleepConsolidation.js";
import { Amygdala, type AmygdalaWeight } from "./regions/Amygdala.js";
import { BasalGanglia } from "./regions/BasalGanglia.js";
import { Brainstem } from "./regions/Brainstem.js";
import { Hippocampus } from "./regions/Hippocampus.js";
import { PrefrontalCortex } from "./regions/PrefrontalCortex.js";
import { SensoryCortex } from "./regions/SensoryCortex.js";
import { Thalamus } from "./regions/Thalamus.js";
import {
  emptyAttributionResult,
  finalizePreviousAttribution,
  generateTurnId,
  memoryCiteToken,
  recipeInjectItem,
  recordTurnAttribution,
  type AttributionTurnResult,
} from "./attribution.js";
import {
  cycleInvariantsMet,
  getInvariantSnapshot,
} from "./invariants.js";
import type {
  BuildContextResult,
  InjectedMemoryItem,
  MemoryPhase,
  MemoryPhaseStatus,
  PipelineInput,
  PipelinePhaseResult,
} from "./types.js";

/** Canonical 8-phase order for cycle-invariant audit logging (IMP-01 / Part III). */
const FULL_CYCLE_ORDER: MemoryPhase[] = [
  "sensory_input",
  "encoding",
  "working_memory",
  "consolidation",
  "long_term_storage",
  "retrieval",
  "sleep_consolidation",
  "output_generation",
];

let _BrainManager: any = null;
async function getBrainManager() {
  if (!_BrainManager) {
    const mod = await import("./BrainManager.js");
    _BrainManager = mod.BrainManager;
  }
  return _BrainManager;
}

export interface PipelineResult {
  phases: PipelinePhaseResult[];
  context?: BuildContextResult;
  extracted?: { semantic_count: number; entity_count: number };
  attribution?: AttributionTurnResult;
  encoded_message?: string;
  goal?: string;
  fusion_hits?: number;
  salience?: AmygdalaWeight;
  procedural_hits?: number;
}

export type { PipelineInput, PipelinePhaseResult };

/** Compact last-turn inject snapshot for Memories / Overview (T6). */
export interface LastInjectSnapshot {
  at: number;
  turn_id: string;
  session_id?: string;
  items: InjectedMemoryItem[];
}

export class MemoryPipeline {
  /** Active phase for cycle-invariant status queries. */
  private static activePhase: MemoryPhase | null = null;
  /** Last completed phase + timestamp (Part III cycle invariant). */
  private static lastCompleted: { phase: MemoryPhase; at: number } | null = null;
  /** Per-phase run counts for diagnostics. */
  private static phaseRunCounts: Partial<Record<MemoryPhase, number>> = {};
  /** Last pre-turn inject provenance (Memories tab + Overview). */
  private static lastInject: LastInjectSnapshot | null = null;
  /**
   * FIX-07: what each session's pending answer was shown, by session id. One
   * process-wide snapshot let a second chat tab or a subagent replace it, and
   * the first chat's answer was then attributed against the wrong memories.
   */
  private static injectBySession = new Map<string, LastInjectSnapshot>();
  private static readonly INJECT_SESSIONS_MAX = 64;
  /** Recipe hints noted before or after φ₈ lastInject is written (MEM-17). */
  private static pendingRecipeInjects: InjectedMemoryItem[] = [];
  /** Last A-stage I₀ for this process (MEM-31). */
  private static lastSalience: AmygdalaWeight | null = null;

  static getActivePhase(): MemoryPhase | null {
    return MemoryPipeline.activePhase;
  }

  /** Last pre-turn inject items (semantic/episodic) with gate reason. */
  static getLastInject(): LastInjectSnapshot | null {
    return MemoryPipeline.lastInject;
  }

  /** JSON payload for `brain/dashboard` and `brain/searchMemories`. */
  static lastInjectPayload(): {
    at: number;
    turn_id: string;
    session_id?: string;
    items: Array<{
      id: number | null;
      kind: string;
      title: string;
      reason: string;
      cite?: string;
      mem_id?: string;
      evidence?: string[];
      gate_passed?: boolean;
      score?: number;
      fts5?: number;
      trigram?: number;
      graph?: number;
      recency?: number;
      importance?: number;
    }>;
  } | null {
    const snap = MemoryPipeline.lastInject;
    if (!snap) return null;
    return {
      at: snap.at,
      turn_id: snap.turn_id,
      session_id: snap.session_id,
      items: snap.items
        .filter((item) => item.kind === "semantic" || item.kind === "episodic" || item.kind === "recipe")
        .map((item) => ({
          id: item.id,
          kind: item.kind,
          title: item.title,
          reason: item.reason,
          cite: item.cite,
          mem_id: item.mem_id,
          evidence: item.evidence,
          gate_passed: item.gate_passed,
          score: item.score,
          channel: item.channel,
          fts5: item.fts5,
          trigram: item.trigram,
          graph: item.graph,
          recency: item.recency,
          importance: item.importance,
        })),
    };
  }

  /** Record a recipe hint/stub as an injected cite for this turn (MEM-17). */
  static noteRecipeInject(recipe: { id: string; title?: string }, reason = "recipe-hint"): InjectedMemoryItem {
    const item = recipeInjectItem(recipe, reason);
    MemoryPipeline.pendingRecipeInjects.push(item);
    if (MemoryPipeline.lastInject) {
      MemoryPipeline.lastInject.items.push(item);
    }
    return item;
  }

  /**
   * NEW-02: the memories this session's pending answer was shown, as sources
   * of what is extracted from the turn. Pinned memories are standing context:
   * they are in every prompt, so nothing is derived from them in particular.
   */
  static injectedSourceRefs(sessionId: string | undefined | null): Array<{ type: "semantic" | "episodic"; id: number }> {
    const snap = MemoryPipeline.injectSnapshotFor(sessionId);
    const refs: Array<{ type: "semantic" | "episodic"; id: number }> = [];
    for (const item of snap?.items ?? []) {
      if (item.pinned || item.standing || typeof item.id !== "number" || !(item.id > 0)) continue;
      if (item.kind === "semantic" || item.kind === "episodic") refs.push({ type: item.kind, id: item.id });
    }
    return refs;
  }

  /**
   * FIX-09: notes a memory tool returned during the turn. They were shown to
   * the model, so they belong to what the turn's answer is attributed against.
   */
  static noteToolInject(
    sessionId: string,
    refs: ReadonlyArray<{ type: "semantic" | "episodic"; id: number; title: string }>,
  ): void {
    const sid = sessionId?.trim();
    if (!sid || refs.length === 0) return;
    let snap = MemoryPipeline.injectBySession.get(sid);
    if (!snap) {
      snap = { at: Date.now(), turn_id: generateTurnId(sid), session_id: sid, items: [] };
      MemoryPipeline.injectBySession.set(sid, snap);
    }
    const seen = new Set(snap.items.map((item) => `${item.kind}:${item.id}`));
    for (const ref of refs) {
      const key = `${ref.type}:${ref.id}`;
      if (!(ref.id > 0) || seen.has(key)) continue;
      seen.add(key);
      snap.items.push({
        id: ref.id,
        kind: ref.type,
        title: ref.title,
        reason: "memory-tool",
        cite: memoryCiteToken(ref.type, String(ref.id)),
        mem_id: String(ref.id),
      });
    }
  }

  /**
   * FIX-06: forget what a session was about to be shown. Called when the
   * build finished after the caller stopped waiting: the model never saw
   * these memories, so they must not be charged as injected and uncited.
   */
  static discardInject(sessionId: string | undefined | null): void {
    const sid = sessionId?.trim();
    if (!sid) return;
    const snap = MemoryPipeline.injectBySession.get(sid);
    MemoryPipeline.injectBySession.delete(sid);
    if (snap && MemoryPipeline.lastInject === snap) MemoryPipeline.lastInject = null;
  }

  /** Test helper — forget lastInject / pending recipe cites / last I₀. */
  static resetInjectStateForTests(): void {
    MemoryPipeline.lastInject = null;
    MemoryPipeline.injectBySession.clear();
    MemoryPipeline.pendingRecipeInjects = [];
    MemoryPipeline.lastSalience = null;
  }

  /** Last Amygdala I₀ from the live pre-turn path (MEM-31). */
  static getLastSalience(): AmygdalaWeight | null {
    return MemoryPipeline.lastSalience;
  }

  private static rememberInject(
    input: PipelineInput,
    items: InjectedMemoryItem[],
  ): LastInjectSnapshot {
    if (input.ephemeral) {
      return {
        at: Date.now(),
        turn_id: input.turn_id?.trim() || generateTurnId(input.session_id),
        session_id: input.session_id,
        items: [...items],
      };
    }
    const recipes = MemoryPipeline.pendingRecipeInjects.splice(0);
    const snap: LastInjectSnapshot = {
      at: Date.now(),
      turn_id: input.turn_id?.trim() || generateTurnId(input.session_id),
      session_id: input.session_id,
      items: [...items, ...recipes],
    };
    MemoryPipeline.lastInject = snap;
    const sid = input.session_id?.trim();
    if (sid) {
      const bySession = MemoryPipeline.injectBySession;
      bySession.delete(sid);
      bySession.set(sid, snap);
      while (bySession.size > MemoryPipeline.INJECT_SESSIONS_MAX) {
        const oldest = bySession.keys().next().value;
        if (oldest === undefined) break;
        bySession.delete(oldest);
      }
    }
    return snap;
  }

  /** The snapshot an answer of this session is attributed against. */
  private static injectSnapshotFor(sessionId: string | undefined | null): LastInjectSnapshot | null {
    const sid = sessionId?.trim();
    if (sid) return MemoryPipeline.injectBySession.get(sid) ?? null;
    // No session on the call: only a snapshot that has none either can be its own.
    const snap = MemoryPipeline.lastInject;
    return snap && !snap.session_id ? snap : null;
  }

  private static injectedItemsForTurn(input: PipelineInput): InjectedMemoryItem[] {
    const items: InjectedMemoryItem[] = [];
    const snap = MemoryPipeline.injectSnapshotFor(input.session_id);
    if (snap) {
      items.push(...snap.items);
    }
    items.push(...MemoryPipeline.pendingRecipeInjects);
    return items;
  }

  /**
   * Bs→H: parse `[mem:id]` cites, persist `brain_attribution`, apply h/u + FSRS
   * when the turn succeeded or the next user turn corrects a cited memory.
   */
  static async attributeTurn(input: PipelineInput): Promise<AttributionTurnResult> {
    try {
      const turnId =
        input.turn_id?.trim() ||
        MemoryPipeline.injectSnapshotFor(input.session_id)?.turn_id ||
        generateTurnId(input.session_id);
      const result = await recordTurnAttribution(
        { ...input, turn_id: turnId },
        MemoryPipeline.injectedItemsForTurn(input),
      );
      // The answer is settled against what it was shown, once. A later turn
      // without a fresh build must not be attributed against this snapshot.
      const sid = input.session_id?.trim();
      if (sid) MemoryPipeline.injectBySession.delete(sid);
      return result;
    } catch {
      return emptyAttributionResult(input.turn_id ?? "");
    }
  }

  /**
   * MEM-59: queue an ablation probe for this turn (opt-in, budgeted) and drain
   * the queue in the background. Never blocks or fails the turn.
   */
  static scheduleAblation(input: PipelineInput, attribution: AttributionTurnResult): void {
    void (async () => {
      try {
        if (!getMemoryConfig().ablation_enabled) return;
        const { maybeEnqueueAblation, drainAblationQueue, getAblationRunner, setAblationRunner, createLlmAblationRunner } =
          await import("./ablation.js");
        if (!getAblationRunner()) {
          const { getLlm } = await import("./manager/runtime.js");
          setAblationRunner(createLlmAblationRunner(getLlm));
        }
        const job = await maybeEnqueueAblation({
          turn_id: attribution.turn_id,
          session_id: input.session_id,
          user_message: input.user_message ?? input.message,
          original_answer: input.assistant_message ?? input.turn_content ?? "",
          outcome: attribution.outcome,
        });
        if (job) await drainAblationQueue();
      } catch {
        /* a probe is optional */
      }
    })();
  }

  /**
   * Part III cycle status (MEM-32).
   * `cycle_invariant_met` is Budget ∧ Reachability ∧ Losslessness ∧
   * Freshness ∧ Erasure, not "a phase ran in the last hour".
   */
  static getPhaseStatus(backgroundConsolidationActive = false): MemoryPhaseStatus {
    const snap = getInvariantSnapshot();
    return {
      active_phase: MemoryPipeline.activePhase,
      last_completed: MemoryPipeline.lastCompleted,
      phase_counts: { ...MemoryPipeline.phaseRunCounts },
      cycle_invariant_met: cycleInvariantsMet(snap),
      budget_invariant_met: snap.budget.met,
      reachability_invariant_met: snap.reachability.met,
      losslessness_invariant_met: snap.losslessness.met,
      freshness_invariant_met: snap.freshness.met,
      erasure_invariant_met: snap.erasure.met,
      background_sleep_active: backgroundConsolidationActive,
      canonical_order: FULL_CYCLE_ORDER,
    };
  }

  private static markPhaseComplete(phase: MemoryPhase): void {
    MemoryPipeline.lastCompleted = { phase, at: Date.now() };
    MemoryPipeline.phaseRunCounts[phase] = (MemoryPipeline.phaseRunCounts[phase] ?? 0) + 1;
  }

  /** Record phase completion from a pre-turn batch. */
  static markPhaseCompletePublic(phase: MemoryPhase): void {
    MemoryPipeline.markPhaseComplete(phase);
  }

  /** Log phase completion + cycle invariant to local audit trail (IMP-01). */
  private static async logPhaseAudit(
    result: PipelinePhaseResult,
    sessionId?: string,
    cycle?: string,
  ): Promise<void> {
    await BrainStore.auditLog(
      `pipeline:${result.phase}`,
      "pipeline",
      sessionId ?? null,
      {
        duration_ms: result.duration_ms,
        success: result.success,
        detail: result.detail,
        cycle,
        ...(result.audit ?? {}),
      },
    ).catch(() => {});
  }

  private static async logCycleInvariant(
    mode: string,
    phases: PipelinePhaseResult[],
    sessionId?: string,
  ): Promise<void> {
    const order = phases.map((p) => p.phase).join("→");
    const snap = getInvariantSnapshot();
    await BrainStore.auditLog("pipeline:cycle_invariant", "pipeline", sessionId ?? null, {
      mode,
      phase_order: order,
      phase_count: phases.length,
      all_succeeded: phases.every((p) => p.success),
      canonical_order: FULL_CYCLE_ORDER.join("→"),
      cycle_invariant_met: cycleInvariantsMet(snap),
      budget_invariant_met: snap.budget.met,
      reachability_invariant_met: snap.reachability.met,
      losslessness_invariant_met: snap.losslessness.met,
      freshness_invariant_met: snap.freshness.met,
      erasure_invariant_met: snap.erasure.met,
    }).catch(() => {});
  }

  private static parseExtractionDetail(
    detail?: string,
  ): { semantic_count: number; entity_count: number } {
    const match = detail?.match(/(\d+) semantic, (\d+) entities/);
    return {
      semantic_count: match ? Number(match[1]) : 0,
      entity_count: match ? Number(match[2]) : 0,
    };
  }

  /**
   * Run a single memory phase.
   */
  static async runPhase(
    phase: MemoryPhase,
    input: PipelineInput,
  ): Promise<PipelinePhaseResult> {
    const start = Date.now();
    MemoryPipeline.activePhase = phase;
    const BrainManager = await getBrainManager();

    try {
      let detail = "";
      let audit: Record<string, unknown> | undefined;

      switch (phase) {
        case "sensory_input": {
          if (input.session_id) {
            const wm = BrainManager.getWorkingMemory();
            SensoryCortex.setFlushHandler(input.session_id, (text) => Thalamus.attend(wm, text));
            SensoryCortex.flushOnTurnBoundary(input.session_id, input.message);
          }
          detail = "input accepted";
          break;
        }

        case "encoding": {
          const result = SensoryCortex.scan(input.message);
          detail = result.safe
            ? "encoded"
            : `sanitized (${result.threats.length} threats)`;
          break;
        }

        case "working_memory": {
          const wm = BrainManager.getWorkingMemory();
          wm.flushOnCallBoundary();
          if (input.session_id) {
            PrefrontalCortex.switchSession(input.session_id);
          }
          const retrieval = await resolveRetrievalQuery({
            message: input.message,
            sessionId: input.session_id,
            retrievalQueryOverride: input.retrieval_query,
          });
          Thalamus.filterTurn(wm, {
            message: input.message,
            role: input.role ?? "user",
            intent: retrieval.intent,
            retrievalQuery: retrieval.retrievalQuery,
          });
          const weight = Amygdala.weight(input.message, input.role ?? "user");
          Thalamus.applySalience(wm, input.message, weight, input.role ?? "user", input.session_id);
          MemoryPipeline.lastSalience = weight;
          if (retrieval.intent === "new_task") {
            PrefrontalCortex.clearGoal(input.session_id);
          }
          const plan = PrefrontalCortex.plan(input.message);
          if (input.goal?.trim()) {
            PrefrontalCortex.setGoal(input.goal, input.session_id);
          } else if (plan.intent) {
            PrefrontalCortex.setGoal(plan.intent, input.session_id);
          }
          detail = `T→A→P (i0=${weight.i0.toFixed(2)})`;
          audit = {
            flow: "T→A→P",
            i0: weight.i0,
            salience: weight.salience,
            valence: weight.valence,
            intent: retrieval.intent,
          };
          break;
        }

        case "consolidation": {
          if (!input.session_id) {
            detail = "skipped (no session)";
            break;
          }
          const hasParts = Boolean(
            input.user_message?.trim() ||
              input.assistant_message?.trim() ||
              input.tool_summary?.trim(),
          );
          if (!input.turn_content && !hasParts) {
            detail = "skipped (no turn content)";
            break;
          }
          const extracted = await Hippocampus.encode(
            input.turn_content ?? input.message ?? "",
            input.role ?? "assistant",
            input.session_id,
            {
              userMessage: input.user_message,
              assistantMessage: input.assistant_message,
              toolSummary: input.tool_summary,
            },
          );
          detail = `${extracted.semantic_count} semantic, ${extracted.entity_count} entities`;
          break;
        }

        case "long_term_storage": {
          if (!input.session_id) {
            detail = "skipped (no session)";
            break;
          }
          const extracted = input.extracted ?? { semantic_count: 0, entity_count: 0 };
          const persisted = await Hippocampus.persistToLongTerm(input.session_id, extracted);
          if (extracted.semantic_count === 0 && extracted.entity_count === 0) {
            detail = persisted.compressed
              ? `M₃/M₄ tree linked ${persisted.compressed} (no new extract)`
              : input.turn_content
                ? "no new knowledge to persist"
                : "skipped (no extraction)";
            break;
          }
          detail = `M₄ promoted ${persisted.promoted}, M₅ recipes ${persisted.recipes}, leftover procedural ${persisted.procedural}, compressed ${persisted.compressed}`;
          break;
        }

        case "retrieval": {
          const hits = await Hippocampus.fusionRetrieve({
            message: input.message,
            session_id: input.session_id,
            retrieval_query: input.retrieval_query,
          });
          detail = `${hits.length} fusion hits`;
          break;
        }

        case "output_generation": {
          const config = getMemoryConfig();
          const mode = getModeSettings(config.memory_mode);
          const query = input.retrieval_query ?? input.message;
          const procedural = await BasalGanglia.selectForTurn({
            query,
            includeProcedures: mode.includeProcedures && config.learning_enabled,
            includePatterns: mode.includePatterns && config.learning_enabled,
          });
          const result = await Brainstem.assemble({
            message: input.message,
            session_id: input.session_id,
            memory_mode: config.memory_mode,
            goal: PrefrontalCortex.resolveGoal(input.goal, input.session_id),
            retrieval_query: input.retrieval_query,
            fusion_hits: input.fusion_hits,
            standing: input.standing,
            procedure_hits: procedural.procedures,
            pattern_hits: procedural.patterns,
            ...memoryWindowBuildFields(input),
          });
          const wm = BrainManager.getWorkingMemory();
          Brainstem.feedbackToThalamus(wm, result);
          MemoryPipeline.rememberInject(input, result.items);
          detail = `${result.items.length} items, B_g=${procedural.procedures.length + procedural.patterns.length}`;
          audit = {
            retrieval_query: query,
            item_count: result.items.length,
            procedural_hits: procedural.procedures.length + procedural.patterns.length,
            items: result.items.map((item) => ({
              id: item.id,
              kind: item.kind,
              cite: item.cite ?? null,
              fusion_score: item.score ?? null,
              fts5: item.fts5 ?? null,
              trigram: item.trigram ?? null,
              graph: item.graph ?? null,
              recency: item.recency ?? null,
              importance: item.importance ?? null,
              topic_id: item.topic_id ?? null,
              task_id: item.task_id ?? null,
              gate_passed: item.gate_passed ?? false,
            })),
          };
          break;
        }

        case "sleep_consolidation": {
          const cycle = await SleepConsolidation.runCycle({ trigger: "manual" });
          detail = `promoted ${cycle.promoted}, pruned ${cycle.pruned}`;
          break;
        }

        default:
          detail = "unknown phase";
      }

      const phaseResult: PipelinePhaseResult = {
        phase,
        duration_ms: Date.now() - start,
        success: true,
        detail,
        audit,
      };
      await MemoryPipeline.logPhaseAudit(phaseResult, input.session_id);
      MemoryPipeline.markPhaseComplete(phase);
      return phaseResult;
    } catch (err) {
      const phaseResult: PipelinePhaseResult = {
        phase,
        duration_ms: Date.now() - start,
        success: false,
        detail: err instanceof Error ? err.message : String(err),
      };
      await MemoryPipeline.logPhaseAudit(phaseResult, input.session_id);
      MemoryPipeline.markPhaseComplete(phase);
      return phaseResult;
    } finally {
      MemoryPipeline.activePhase = null;
    }
  }

  /**
   * Live pre-turn path (MEM-31): S → T → A → P → H → B_g → B_s.
   * NeuralArchitecture.processPreTurn calls this method.
   */
  static async runPreTurn(input: PipelineInput): Promise<PipelineResult> {
    const BrainManager = await getBrainManager();
    const wm = BrainManager.getWorkingMemory();
    const phases: PipelinePhaseResult[] = [];

    // S — encode
    const sensoryStart = Date.now();
    let message = input.message;
    if (input.session_id) {
      SensoryCortex.setFlushHandler(input.session_id, (text) =>
        Thalamus.filterAndAttend(wm, text),
      );
      message = SensoryCortex.flushOnTurnBoundary(input.session_id, input.message);
    }
    phases.push({
      phase: "sensory_input",
      duration_ms: Date.now() - sensoryStart,
      success: true,
      detail: "input accepted",
    });

    const encodingStart = Date.now();
    const scan = SensoryCortex.scan(message);
    const encodedMessage = scan.cleaned;
    phases.push({
      phase: "encoding",
      duration_ms: Date.now() - encodingStart,
      success: true,
      detail: scan.safe
        ? "encoded"
        : `sanitized (${scan.threats.length} threats)`,
    });

    // B_s→H of the previous turn (correction / delayed accept). Not for a side
    // build: a subagent's prompt is not the user's next message (FIX-07).
    if (!input.ephemeral) {
      await finalizePreviousAttribution({
        session_id: input.session_id,
        user_message: encodedMessage,
        user_corrected: input.user_corrected,
      }).catch(() => undefined);
    }

    // T — filter (intent needed for new-task / continuation)
    const wmStart = Date.now();
    wm.flushOnCallBoundary();
    if (input.session_id) {
      PrefrontalCortex.switchSession(input.session_id);
    }
    const retrieval = await resolveRetrievalQuery({
      message: encodedMessage,
      sessionId: input.session_id,
      retrievalQueryOverride: input.retrieval_query,
      workingMemoryItems: wm.getAll().map((item: { content: string; source: string; added_at: number }) => ({
        content: item.content,
        source: item.source,
        added_at: item.added_at,
      })),
    });

    if (input.session_id) {
      const { ensureTaskForTurn } = await import("./TaskContext.js");
      await ensureTaskForTurn(input.session_id, encodedMessage, retrieval.intent).catch(
        () => undefined,
      );
    }

    Thalamus.filterTurn(wm, {
      message: encodedMessage,
      role: input.role ?? "user",
      intent: retrieval.intent,
      retrievalQuery: retrieval.retrievalQuery,
    });

    // A — salience weight → I₀
    const weight = Amygdala.weight(encodedMessage, input.role ?? "user");
    Thalamus.applySalience(wm, encodedMessage, weight, input.role ?? "user", input.session_id);
    MemoryPipeline.lastSalience = weight;

    // P — plan / C_goal (after T and A)
    if (retrieval.intent === "new_task") {
      PrefrontalCortex.clearGoal(input.session_id);
    }
    const plan = PrefrontalCortex.plan(encodedMessage);
    if (input.goal?.trim()) {
      PrefrontalCortex.setGoal(input.goal, input.session_id);
    } else if (plan.intent) {
      PrefrontalCortex.setGoal(plan.intent, input.session_id);
    }
    phases.push({
      phase: "working_memory",
      duration_ms: Date.now() - wmStart,
      success: true,
      detail: `T→A→P (i0=${weight.i0.toFixed(2)})`,
      audit: {
        flow: "T→A→P",
        i0: weight.i0,
        salience: weight.salience,
        valence: weight.valence,
        intent: retrieval.intent,
      },
    });

    const config = getMemoryConfig();
    const mode = getModeSettings(config.memory_mode);

    // H — recall
    const retrievalStart = Date.now();
    const { BeamCapacity } = await import("./beamCapacity.js");
    const { getTheoremParams } = await import("./memoryConfigAccess.js");
    const { getLastSearchMeta, setLastSearchMeta } = await import("./channelCost.js");
    let fusionResults = await Hippocampus.fusionRetrieve({
      message: encodedMessage,
      session_id: input.session_id,
      retrieval_query: retrieval.retrievalQuery,
      includeEpisodic: mode.includeEpisodic,
      recordInject: false,
    });
    const beam = getTheoremParams().treeBeamB;
    const treeLeaves = BeamCapacity.treeRoutedCount(fusionResults);
    const gwOverBeam = BeamCapacity.exceedsBeamCapacity(treeLeaves, beam);
    BeamCapacity.record(gwOverBeam);
    Hippocampus.replanFromHits(fusionResults, input.session_id);
    let hops = 1;
    if (gwOverBeam) {
      const titles = fusionResults
        .filter((h) => (h.ranks?.tree ?? 0) >= 1 || (h.scores.tree ?? 0) > 0)
        .map((h) => {
          const data = h.data as { title?: string; content?: string };
          return (data.title ?? data.content ?? "").slice(0, 80);
        });
      PrefrontalCortex.replanForCapacity(titles, input.session_id);
      const hint = PrefrontalCortex.getRecentKnowledgeHint(input.session_id);
      const extraOrTerms = hint
        ? hint.split(/\s+/).map((t) => t.trim()).filter((t) => t.length >= 3).slice(0, 8)
        : [];
      if (extraOrTerms.length > 0) {
        const hop2 = await Hippocampus.fusionRetrieve({
          message: encodedMessage,
          session_id: input.session_id,
          retrieval_query: retrieval.retrievalQuery,
          includeEpisodic: mode.includeEpisodic,
          recordInject: false,
          extraOrTerms,
        });
        Hippocampus.replanFromHits(hop2, input.session_id);
        const merged = new Map<string, (typeof fusionResults)[number]>();
        for (const hit of [...fusionResults, ...hop2]) {
          const key = `${hit.type}:${hit.id}`;
          const prev = merged.get(key);
          if (!prev || hit.score > prev.score) merged.set(key, hit);
        }
        fusionResults = [...merged.values()].sort((a, b) => b.score - a.score);
        hops = 2;
      }
    }
    // FIX-32: inject_count is written by assembly, for what it selected.
    const meta = getLastSearchMeta();
    if (meta) setLastSearchMeta({ ...meta, hops, gwOverBeam });
    phases.push({
      phase: "retrieval",
      duration_ms: Date.now() - retrievalStart,
      success: true,
      detail: `${fusionResults.length} fusion hits`,
      audit: {
        retrieval_query: retrieval.retrievalQuery,
        hit_count: fusionResults.length,
        hops,
        gw_over_beam: gwOverBeam,
        tree_routed: treeLeaves,
        beam_capacity_share: BeamCapacity.share(),
        channel_costs: meta?.channels,
      },
    });

    // B_g — procedures before B_s
    const procedural = await BasalGanglia.selectForTurn({
      query: retrieval.retrievalQuery,
      includeProcedures: mode.includeProcedures && config.learning_enabled,
      includePatterns: mode.includePatterns && config.learning_enabled,
    });

    // B_s — generate
    const outputStart = Date.now();
    const goal = PrefrontalCortex.resolveGoal(input.goal, input.session_id);
    const context = await Brainstem.assemble({
      message: encodedMessage,
      session_id: input.session_id,
      memory_mode: config.memory_mode,
      goal,
      retrieval_query: retrieval.retrievalQuery,
      fusion_hits: fusionResults,
      standing: input.standing,
      procedure_hits: procedural.procedures,
      pattern_hits: procedural.patterns,
      ...memoryWindowBuildFields(input),
    });
    Brainstem.feedbackToThalamus(wm, context);
    MemoryPipeline.rememberInject(input, context.items);
    phases.push({
      phase: "output_generation",
      duration_ms: Date.now() - outputStart,
      success: true,
      detail: `${context.items.length} items, B_g=${procedural.procedures.length + procedural.patterns.length}`,
      audit: {
        retrieval_query: retrieval.retrievalQuery,
        item_count: context.items.length,
        procedural_hits: procedural.procedures.length + procedural.patterns.length,
        recent_overflow: context.recent_overflow ?? false,
        summary_node_id: context.summary_node_id ?? null,
        dropped_turn_ids: context.dropped_turn_ids ?? [],
        items: context.items.map((item) => ({
          id: item.id,
          kind: item.kind,
          title: item.title,
          reason: item.reason,
          cite: item.cite ?? null,
          evidence: item.evidence,
          fusion_score: item.score ?? null,
          fts5: item.fts5 ?? null,
          trigram: item.trigram ?? null,
          graph: item.graph ?? null,
          recency: item.recency ?? null,
          importance: item.importance ?? null,
          topic_id: item.topic_id ?? null,
          task_id: item.task_id ?? null,
          gate_passed: item.gate_passed ?? false,
        })),
      },
    });

    for (const phase of phases) {
      await MemoryPipeline.logPhaseAudit(phase, input.session_id, "pre_turn");
      MemoryPipeline.markPhaseCompletePublic(phase.phase);
    }
    await MemoryPipeline.logCycleInvariant("pre_turn", phases, input.session_id);

    if (context.memory_tokens_saved && context.memory_tokens_saved > 0) {
      BrainManager.recordCompressionMetrics(context.memory_tokens_saved);
    }
    if (context.context) {
      const window = resolveMemoryWindow({
        llm: input.llm,
        model: input.model,
        contextLength: context.w ?? input.w,
        maxTokens: context.w_out ?? input.w_out,
        remember: Boolean(input.llm || input.model),
      });
      const tokensUsed = countMemoryTokens(context.context);
      BrainManager.recordContextBuild(tokensUsed, context.w ?? window.w);
    }

    return {
      phases,
      context,
      encoded_message: encodedMessage,
      goal,
      fusion_hits: fusionResults.length,
      salience: weight,
      procedural_hits: procedural.procedures.length + procedural.patterns.length,
    };
  }

  /**
   * Post-turn pipeline: φ₄ → φ₅
   */
  static async runPostTurn(input: PipelineInput): Promise<PipelineResult> {
    const phases: PipelinePhaseResult[] = [];
    const config = getMemoryConfig();
    if (input.session_id) {
      try {
        const { noteScopeActivity } = await import("./idleSleep.js");
        noteScopeActivity(input.session_id);
      } catch {
        /* idle timer is optional */
      }
    }
    // FIX-38: the post-turn write records attribution before it decides how
    // to extract. Recording it again here doubled the work for every turn the
    // model extractor stored nothing from.
    const attribution =
      (input.attribution as AttributionTurnResult | undefined) ??
      (await MemoryPipeline.attributeTurn(input));
    if (!input.attribution) MemoryPipeline.scheduleAblation(input, attribution);

    if (!config.enable_knowledge_extraction && !config.auto_extract_enabled) {
      return { phases, extracted: { semantic_count: 0, entity_count: 0 }, attribution };
    }

    const consolidation = await MemoryPipeline.runPhase("consolidation", input);
    phases.push(consolidation);

    const extracted = MemoryPipeline.parseExtractionDetail(consolidation.detail);

    const storage = await MemoryPipeline.runPhase("long_term_storage", {
      ...input,
      extracted,
    });
    phases.push(storage);

    if (extracted.semantic_count > 0 || extracted.entity_count > 0) {
      // BasalGanglia→procedural: record successful extraction pattern
      if (config.learning_enabled && input.turn_content) {
        const { BasalGanglia } = await import("./regions/BasalGanglia.js");
        const signature = input.turn_content
          .slice(0, 120)
          .replace(/\s+/g, " ")
          .trim();
        if (signature.length >= 20) {
          await BasalGanglia.recordSuccess({
            goal_type: "coding",
            pattern_signature: signature,
            description: `Turn extraction: ${extracted.semantic_count} semantic, ${extracted.entity_count} entities`,
            success: true,
          }).catch(() => {});
        }
      }
    }

    await MemoryPipeline.logCycleInvariant("post_turn", phases, input.session_id);

    return { phases, extracted, attribution };
  }

  /**
   * Full 8-phase cycle: φ₁ → φ₈ (debug / consolidation runs).
   * Runs pre-turn retrieval+output, post-turn consolidation+storage, then sleep.
   */
  static async runFullCycle(input: PipelineInput): Promise<PipelineResult> {
    const pre = await MemoryPipeline.runPreTurn(input);
    const phases = [...pre.phases];

    if (input.turn_content && input.session_id) {
      const consolidation = await MemoryPipeline.runPhase("consolidation", input);
      phases.push(consolidation);
      const extracted = MemoryPipeline.parseExtractionDetail(consolidation.detail);
      phases.push(
        await MemoryPipeline.runPhase("long_term_storage", { ...input, extracted }),
      );
    } else {
      phases.push({
        phase: "consolidation",
        duration_ms: 0,
        success: true,
        detail: "skipped (no turn content)",
      });
      phases.push({
        phase: "long_term_storage",
        duration_ms: 0,
        success: true,
        detail: "skipped (no turn content)",
      });
    }

    phases.push(await MemoryPipeline.runPhase("sleep_consolidation", input));

    await MemoryPipeline.logCycleInvariant("full_cycle", phases, input.session_id);

    const lastConsolidation = phases.find((p) => p.phase === "consolidation");
    const extracted = MemoryPipeline.parseExtractionDetail(lastConsolidation?.detail);
    const attribution = await MemoryPipeline.attributeTurn(input);

    return { phases, context: pre.context, extracted, attribution };
  }
}
