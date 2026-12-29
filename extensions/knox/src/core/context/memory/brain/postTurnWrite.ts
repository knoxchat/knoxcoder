/**
 * T1 post-turn write: LLM is the primary extractor when available;
 * heuristic AutoMemory runs only when the LLM stored nothing.
 * Both writers go through storeSemanticDeduped if they run.
 */
import { parseMemoryCites } from "./attribution.js";
import { AutoMemory } from "./AutoMemory.js";
import { MemoryPipeline } from "./MemoryPipeline.js";

export interface PostTurnWriteInput {
  sessionId: string;
  userMessage: string;
  assistantMessage: string;
  toolSummary?: string;
  title?: string;
  workspaceDir?: string;
  turnId?: string;
  turnSucceeded?: boolean;
  userCorrected?: boolean;
  recipeHint?: string;
}

export interface PostTurnWriteResult {
  success: boolean;
  stored: number;
  skipped: boolean;
  llm_used: boolean;
  heuristic_used: boolean;
}

function emptyWriteResult(skipped: boolean): PostTurnWriteResult {
  return { success: true, stored: 0, skipped, llm_used: false, heuristic_used: false };
}

/** The user message and the reply of the turn that just ended, as episodic rows. */
async function turnEpisodicRefs(sessionId: string): Promise<Array<{ type: "episodic"; id: number }>> {
  try {
    const { BrainStore } = await import("./BrainStore.js");
    const db = await BrainStore.get();
    const refs: Array<{ type: "episodic"; id: number }> = [];
    for (const role of ["user", "assistant"]) {
      const row = (await db.get(
        `SELECT id FROM brain_episodic
          WHERE session_id = ? AND role = ? AND tombstoned_at IS NULL
          ORDER BY id DESC LIMIT 1`,
        [sessionId, role],
      )) as { id: number } | undefined;
      if (row?.id) refs.push({ type: "episodic", id: Number(row.id) });
    }
    return refs;
  } catch {
    return [];
  }
}

export async function runPostTurnWrite(
  data: PostTurnWriteInput,
): Promise<PostTurnWriteResult> {
  // FIX-05: off means no new writes and no attribution.
  const { isBrainEnabled } = await import("./store/dbSafety.js");
  if (!isBrainEnabled()) return emptyWriteResult(true);

  const { BrainManager } = await import("./BrainManager.js");
  const { BrainStore } = await import("./BrainStore.js");

  const userMessage = data.userMessage?.trim() ?? "";
  const assistantMessage = data.assistantMessage?.trim() ?? "";
  const toolSummary = data.toolSummary?.trim() ?? "";
  const extractable = [userMessage, assistantMessage].filter(Boolean).join("\n\n");

  await BrainStore.get();
  const attributionInput = {
    message: assistantMessage || userMessage,
    session_id: data.sessionId,
    role: "assistant",
    user_message: userMessage || undefined,
    assistant_message: assistantMessage || undefined,
    tool_summary: toolSummary || undefined,
    turn_id: data.turnId,
    turn_succeeded: data.turnSucceeded,
    user_corrected: data.userCorrected,
    recipe_hint: data.recipeHint,
  } as const;
  // NEW-02: read what the answer was shown before attribution settles (and
  // releases) the turn's injection record.
  const shown = MemoryPipeline.injectedSourceRefs(data.sessionId);
  const cited = new Set(parseMemoryCites(assistantMessage).map((cite) => `${cite.type}:${cite.mem_id}`));
  const attribution = await MemoryPipeline.attributeTurn(attributionInput).catch(() => undefined);
  // A probe is scheduled for every attributed turn, not only for the ones
  // that fall through to the heuristic extractor.
  if (attribution) MemoryPipeline.scheduleAblation(attributionInput, attribution);

  // FIX-21: every finished turn resets the idle timer. It used to be armed
  // only on the heuristic fallback below, which a turn skips when it is short
  // or when the model extractor stored something.
  try {
    const { noteScopeActivity } = await import("./idleSleep.js");
    noteScopeActivity(data.sessionId);
  } catch {
    // The timer is best effort.
  }

  // FIX-31: this turn's rows become leaves of the conversation's summary
  // tree now, with their ancestors' term sketches, instead of at the next
  // consolidation. Not awaited: routing is an index, the turn does not wait
  // for it, and the lexical index already holds the rows.
  void (async () => {
    try {
      const { ingestSessionLeaves } = await import("./SummaryTree.js");
      await ingestSessionLeaves(data.sessionId);
    } catch {
      // Consolidation links what this missed.
    }
  })();

  const minChars = BrainStore.getConfig().post_turn_min_chars ?? 80;
  if (
    AutoMemory.shouldSkipPostTurnExtract({
      userMessage,
      assistantMessage,
      toolSummary,
      minChars,
    })
  ) {
    return emptyWriteResult(true);
  }

  await BrainManager.trackSession(
    data.sessionId,
    data.title?.trim() || "Chat session",
    data.workspaceDir ?? "",
  );

  // NEW-04: with idle extraction on, no model is called after a turn. The
  // conversation is read whole once it goes quiet; the rules below still
  // catch what the user states outright in the meantime.
  const perTurnModel = BrainStore.getConfig().extract_on_idle === false;
  const llmResult = !perTurnModel
    ? { memories_created: 0, entities_created: 0, patterns_recorded: 0, llm_used: false }
    : await BrainManager.llmPostActionMemory(
    userMessage.substring(0, 500) || "chat turn",
    [assistantMessage, toolSummary].filter(Boolean).join("\n").substring(0, 2000),
    data.sessionId,
    // Sources: the turn itself and the memories its answer cited. The rest of
    // what was shown only bounds the trust of what is extracted.
    [...(await turnEpisodicRefs(data.sessionId)), ...shown.filter((ref) => cited.has(`${ref.type}:${ref.id}`))],
    shown.filter((ref) => !cited.has(`${ref.type}:${ref.id}`)),
  ).catch(() => ({
    memories_created: 0,
    entities_created: 0,
    patterns_recorded: 0,
    llm_used: false,
  }));

  const llmStored = llmResult.memories_created ?? 0;
  if (llmStored > 0) {
    return {
      success: true,
      stored: llmStored,
      skipped: false,
      llm_used: Boolean(llmResult.llm_used),
      heuristic_used: false,
    };
  }

  const pipelineResult = await MemoryPipeline.runPostTurn({
    message: assistantMessage || userMessage,
    session_id: data.sessionId,
    role: "assistant",
    turn_content: extractable || undefined,
    user_message: userMessage || undefined,
    assistant_message: assistantMessage || undefined,
    tool_summary: toolSummary || undefined,
    turn_id: data.turnId,
    turn_succeeded: data.turnSucceeded,
    user_corrected: data.userCorrected,
    recipe_hint: data.recipeHint,
    attribution,
  });

  const heuristicStored =
    (pipelineResult.extracted?.semantic_count ?? 0) +
    (pipelineResult.extracted?.entity_count ?? 0);

  return {
    success: true,
    stored: heuristicStored,
    skipped: false,
    llm_used: Boolean(llmResult.llm_used),
    heuristic_used: true,
  };
}
