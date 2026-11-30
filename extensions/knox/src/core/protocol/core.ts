import {
  ConfigResult,
  DevDataLogEvent,
  ModelRole,
} from "knoxdev-package/config-yaml";


import { ProfileDescription } from "../config/ConfigHandler";
import { SharedConfigSchema } from "../config/sharedConfig";
import type { MemoryCategory } from "../context/memory/types";
import type { SemanticCategory, MemoryBrainAction } from "../context/memory/brain/types";
import {
  GlobalContextModelSelections,
  ReasoningEffortPrefs,
} from "../util/GlobalContext";

import type {
  BrowserSerializedKnoxConfig,
  ChatMessage,
  ContextItem,
  ContextItemWithId,
  ContextSubmenuItem,
  DiffLine,
  ExperimentalModelRoles,
  FileSymbolMap,
  IdeSettings,
  LLMFullCompletionOptions,
  ModelDescription,
  PromptLog,
  RangeInFile,
  Session,
  SessionMetadata,
  SlashCommandDescription,
  ToolCall,
} from "../";
import type { AgentJobsRequest, AgentJobsResponse } from "./agentJobs";
import type {
  OrgActionResult,
  OrgArtifactDetail,
  OrgAuditExportRequest,
  OrgAuditExportResult,
  OrgRedBuildRequest,
  OrgRedBuildResult,
  OrgRoadmapRequest,
  OrgRoadmapResult,
  OrgSpecRequest,
  OrgSpecResult,
  OrgBoardSnapshot,
  OrgCeoAction,
  OrgEventsResult,
  OrgLedgerSummary,
  OrgRunRequest,
  OrgRunResult,
  OrgConfigResult,
  OrgConfigSetRequest,
  OrgConfigSnapshot,
  OrgInsights,
  OrgTicketDiff,
  OrgTicketDiffRequest,
  OrgWhyFile,
} from "./org";



export interface ListHistoryOptions {
  offset?: number;
  limit?: number;
  workspaceDirectory?: string;
}

export type ToCoreFromIdeOrWebviewProtocol = {
  // Special
  ping: [string, string];
  abort: [undefined, void];

  // History
  "history/list": [ListHistoryOptions, SessionMetadata[]];
  "history/search": [
    { query: string; workspaceDirectory?: string; limit?: number },
    { sessionId: string; snippet: string }[],
  ];
  "history/delete": [{ id: string }, void];
  "history/load": [{ id: string }, Session];
  "history/save": [Session, void];
  "devdata/log": [DevDataLogEvent, void];
  "config/addOpenAiKey": [string, void];
  "config/addModel": [
    {
      model: ModelDescription;
      role?: keyof ExperimentalModelRoles;
    },
    string,
  ];
  "config/newPromptFile": [undefined, void];
  "config/ideSettingsUpdate": [IdeSettings, void];
  "config/getSerializedProfileInfo": [
    undefined,
    {
      result: ConfigResult<BrowserSerializedKnoxConfig>;
      profileId: string | null;
    },
  ];
  "config/deleteModel": [{ title: string }, void];
  "config/addPrompt": [
    {
      name: string;
      description: string;
      prompt: string;
    },
    void,
  ];
  "config/reload": [undefined, ConfigResult<BrowserSerializedKnoxConfig>];
  "config/listProfiles": [
    undefined,
    { profiles: ProfileDescription[] | null; selectedProfileId: string | null },
  ];
  "config/refreshProfiles": [undefined, void];
  "config/openProfile": [{ profileId: string | undefined }, void];
  "config/updateSharedConfig": [SharedConfigSchema, SharedConfigSchema];
  "config/updateSelectedModel": [
    {
      profileId: string;
      role: ModelRole;
      title: string | null;
    },
    GlobalContextModelSelections,
  ];
  "ui/getReasoningEffortPrefs": [undefined, ReasoningEffortPrefs];
  "ui/updateReasoningEffortPrefs": [
    Partial<ReasoningEffortPrefs>,
    ReasoningEffortPrefs,
  ];
  "context/getContextItems": [
    {
      name: string;
      query: string;
      fullInput: string;
      selectedCode: RangeInFile[];
      selectedModelTitle: string;
    },
    ContextItemWithId[],
  ];
  "context/getSymbolsForFiles": [{ uris: string[] }, FileSymbolMap];
  "context/getAutoContext": [
    {
      message: string;
      existingContextPaths: string[];
      modelName?: string;
    },
    ContextItem[],
  ];
  // Memory management
  "memory/create": [
    {
      category: MemoryCategory;
      title: string;
      content: string;
      source: string;
      keywords?: string;
      relevanceScore?: number;
      ttlDays?: number | null;
    },
    { id: number },
  ];
  "memory/search": [
    { query: string; category?: MemoryCategory; limit?: number },
    { items: any[] },
  ];
  "memory/delete": [{ id: number }, { success: boolean }];
  "memory/list": [undefined, { items: any[] }];
  "memory/cleanup": [undefined, { removed: number }];
  // Memory Brain — human-brain-like persistent memory across all sessions
  "brain/dispatch": [
    { action: MemoryBrainAction; [key: string]: any },
    { result: string },
  ];
  "brain/trackSession": [
    { sessionId: string; title: string; workspaceDir: string },
    void,
  ];
  "brain/recordMessage": [
    { sessionId: string; role: string; content: string; type?: string; tokenCount?: number; importance?: number; metadata?: Record<string, unknown> },
    { id: number },
  ];
  "brain/recordSoulEvent": [
    {
      sessionId: string;
      kind: "tool_success" | "tool_denied" | "tool_error" | "restore" | "compaction"
        | "build:fail" | "build:pass" | "qemu:panic" | "bisect:step" | "user_correction";
      toolName?: string;
      files?: string[];
      workspaceCheckpointId?: string;
      memoryCheckpointId?: number;
      ok: boolean;
      policy?: "allow" | "ask" | "deny";
      summary: string;
      recipeId?: string;
      metadata?: Record<string, unknown>;
    },
    { id: number },
  ];
  "brain/getLastSoulEvent": [
    { sessionId: string },
    {
      event: {
        sessionId: string;
        kind: string;
        toolName?: string;
        files: string[];
        workspaceCheckpointId?: string;
        memoryCheckpointId?: number;
        ok: boolean;
        summary: string;
        episodicId: number;
      } | null;
    },
  ];
  "brain/autoStore": [
    {
      taskDescription: string;
      filesModified: string[];
      sessionSummary?: string;
      sessionId?: string;
    },
    { success: boolean },
  ];
  "brain/buildContext": [
    {
      message: string;
      sessionId?: string;
      maxTokens?: number;
      goal?: string;
      memoryMode?: "full" | "summarized" | "selective";
    },
    {
      context: string;
      items?: Array<{
        id: number | null;
        kind: string;
        title: string;
        reason: string;
        category?: string;
        score?: number;
        pinned?: boolean;
        fts5?: number;
        trigram?: number;
        graph?: number;
        recency?: number;
        importance?: number;
        topic_id?: number | null;
        task_id?: string | null;
        gate_passed?: boolean;
        evidence?: string[];
      }>;
    },
  ];
  "brain/pinMemory": [{ id: number }, { success: boolean }];
  "brain/unpinMemory": [{ id: number }, { success: boolean }];
  "brain/mismatchMemory": [
    { id: number; sessionId?: string },
    { success: boolean },
  ];
  "brain/getAuditLog": [
    { action?: string; limit?: number; since?: string } | undefined,
    {
      entries: Array<{
        id: number;
        action: string;
        target_type: string;
        target_id: string | number | null;
        details: unknown;
        created_at: string;
      }>;
    },
  ];
  "brain/pinMemories": [{ ids: number[] }, { updated: number; failed: number }];
  "brain/unpinMemories": [{ ids: number[] }, { updated: number; failed: number }];
  "brain/deleteMemories": [
    { ids: number[] },
    { deleted: number; failed: number; errors: string[] },
  ];
  "brain/store": [
    { category: SemanticCategory; title: string; content: string; keywords?: string; importance?: number; session_id?: string; ttl_days?: number | null },
    { id: number },
  ];
  "brain/updateMemory": [
    { id: number; category: SemanticCategory; title: string; content: string; keywords?: string },
    { success: boolean },
  ];
  "brain/recall": [
    { query: string; category?: SemanticCategory; session_id?: string; limit?: number; include_episodic?: boolean },
    { result: any },
  ];
  "brain/stats": [undefined, { stats: any }];
  "brain/dashboard": [
    undefined,
    {
      stats: any;
      health: any;
      graphStats: any;
      sessions: any[];
      healthScore: any;
      consolidation: any;
    },
  ];
  "brain/consolidate": [undefined, { result: any }];
  // Direct GUI endpoints (return structured JSON, not formatted text)
  "brain/graphStats": [
    undefined,
    {
      total_entities: number;
      total_edges: number;
      entity_types: Record<string, number>;
      max_entities?: number;
      channel_size?: number;
      cap_utilization?: number;
      at_cap?: boolean;
      is_capacity?: boolean;
      max_depth?: number;
      depth_decay_gamma?: number;
      ppr_alpha?: number;
      ppr_epsilon?: number;
    },
  ];
  "brain/searchEntities": [{ query: string; entity_type?: string; limit?: number }, { entities: any[] }];
  "brain/listEntities": [
    { query?: string; entity_type?: string; limit?: number; offset?: number } | undefined,
    { entities: any[]; total: number },
  ];
  "brain/exploreGraph": [{ entity_id: number; depth?: number }, { result: any }];
  "brain/getConfig": [undefined, { config: any }];
  "brain/updateConfig": [{ key: string; value: string }, { success: boolean }];
  "brain/optimize": [undefined, { message: string }];
  "brain/heal": [{ action?: string } | undefined, { results: any[] }];
  "brain/export": [
    { password?: string } | undefined,
    { data: string; filePath?: string; encrypted?: boolean },
  ];
  "brain/import": [
    { filePath?: string; data?: string; password?: string },
    { result: string },
  ];
  "brain/deleteMemory": [{ id: number }, { success: boolean }];
  "brain/archiveMemory": [{ id: number }, { success: boolean }];
  "brain/archiveMemories": [
    { ids: number[] },
    { archived: number; failed: number },
  ];
  "brain/searchMemories": [
    {
      query?: string;
      category?: string;
      tier?: string;
      pinned?: boolean;
      limit?: number;
      offset?: number;
    },
    { memories: any[] },
  ];
  "brain/listSessions": [
    { limit?: number; workspace_directory?: string },
    { sessions: any[] },
  ];
  "brain/summarizeSession": [{ session_id: string }, { summary: string }];
  // Cross-session backlog search
  "brain/searchBacklogs": [
    {
      query: string;
      limit?: number;
      session_ids?: string[];
      session_id?: string;
      workspace_dir?: string;
      date_from?: string;
      date_to?: string;
      roles?: string[];
      include_semantic?: boolean;
      include_episodic?: boolean;
    },
    { result: any },
  ];
  // LLM-enhanced memory operations
  "brain/llmExtractEntities": [
    { text: string; session_id?: string },
    { result: any },
  ];
  "brain/llmSummarizeSession": [
    { session_id: string; detail_level?: string },
    { summary: string; llm_used: boolean },
  ];
  "brain/llmEvaluateImportance": [
    { content: string; role?: string; context?: string },
    { score: number; reason: string; llm_used: boolean },
  ];
  "brain/llmPostActionMemory": [
    { action_description: string; action_result: string; session_id?: string },
    { result: any },
  ];
  // Checkpoint / rollback
  "brain/createCheckpoint": [
    { label: string },
    { checkpoint: any },
  ];
  "brain/listCheckpoints": [
    { limit?: number },
    { checkpoints: any[] },
  ];
  "brain/rollbackCheckpoint": [
    { checkpoint_id: number },
    { result: string },
  ];
  "brain/deleteCheckpoint": [
    { checkpoint_id: number },
    { success: boolean },
  ];
  "brain/runPipeline": [
    {
      mode: "pre_turn" | "post_turn" | string;
      message?: string;
      sessionId?: string;
      role?: string;
      goal?: string;
      maxTokens?: number;
      turnContent?: string;
    },
    { phases: any[]; context?: string; items?: any[]; extracted?: any },
  ];
  "brain/getEffectiveContext": [
    undefined,
    {
      c_addr: number;
      c_use: number;
      w: number;
      rec_rolling?: number;
      h_0_85?: number;
      sigma?: number;
      epsilon_b?: number | null;
      epsilon_b_note?: string;
      epsilon_s?: number;
      epsilon_omega?: number;
      rec_w?: number;
      theorem_held?: boolean;
      levels?: Array<{
        id: string;
        name: string;
        tokens: number;
        ratio?: number;
        effective_tokens?: number;
        role?: "buffer" | "store";
        in_c_addr?: boolean;
      }>;
      tier_tokens: Record<string, number>;
      active_window_tokens?: number;
      context_max_tokens?: number;
      last_context_tokens_used?: number;
      last_context_max_tokens?: number;
      window_utilization?: number;
      memory_levels?: Array<{
        id: string;
        name: string;
        tokens: number;
        ratio?: number;
        effective_tokens?: number;
        role?: "buffer" | "store";
        in_c_addr?: boolean;
      }>;
      graph_entity_count?: number;
      graph_channel_size?: number;
      graph_role?: "channel";
      graph_is_capacity?: boolean;
      compression_ratios?: {
        active: number;
        hot: number;
        warm: number;
        cold: number;
        frozen: number;
      };
      memory_tokens_saved?: number;
    },
  ];
  "brain/getPhaseStatus": [
    undefined,
    {
      active_phase: string | null;
      last_completed?: { phase: string; at: number } | null;
      phase_counts?: Record<string, number>;
      cycle_invariant_met?: boolean;
      budget_invariant_met?: boolean;
      reachability_invariant_met?: boolean;
      losslessness_invariant_met?: boolean;
      freshness_invariant_met?: boolean;
      erasure_invariant_met?: boolean;
      background_sleep_active?: boolean;
      canonical_order?: string[];
    },
  ];
  "brain/getReviewDue": [
    { limit?: number } | undefined,
    {
      items: Array<{
        memory_id: number;
        category: string;
        title: string;
        importance_score: number;
        retrieval_count: number;
        last_accessed_at: string;
        current_retention: number;
        strength: number;
        next_optimal_review: string;
        days_until_review: number;
        overdue: boolean;
      }>;
      count: number;
    },
  ];
  "brain/getEbbinghausStats": [
    undefined,
    {
      config: {
        baseStrength: number;
        lambda: number;
        pruneThreshold: number;
        reviewThreshold: number;
        strengtheningAlpha: number;
        repetitionBeta: number;
        salienceWeight: number;
        importanceWeight: number;
      };
      review_due_count: number;
      avg_retention: number;
    },
  ];
  "brain/routeTask": [
    { message: string; toolCount?: number; codeBlockCount?: number },
    { difficulty: string; score: number; modelId: string; w?: number; wOut?: number },
  ];
  "brain/runAutonomousLoop": [
    {
      sessionId: string;
      goal: string;
      maxIterations?: number;
      modelTitle?: string;
      permissionMode?: "acceptEdits" | "fullAuto";
      toolSettings?: Record<
        string,
        "allowedWithPermission" | "allowedWithoutPermission" | "disabled"
      >;
      sessionAllowlist?: string[];
    },
    {
      success: boolean;
      iterations: number;
      final_result: string;
      cancelled: boolean;
      checkpoints_created: number;
    },
  ];
  "brain/resolveAutonomousTool": [
    {
      sessionId: string;
      callId: string;
      allow: boolean;
      always?: boolean;
    },
    { ok: boolean },
  ];
  "brain/cancelAutonomousLoop": [
    { sessionId: string },
    { cancelled: boolean },
  ];
  "brain/getAutonomousLoopStatus": [
    { sessionId: string },
    {
      session_id: string;
      goal: string;
      iteration: number;
      max_iterations: number;
      running: boolean;
      last_result?: string;
      checkpoints_created: number;
      started_at: string;
    } | null,
  ];
  "brain/useSessionAsContext": [
    { sessionId: string },
    { ok: boolean; pinned: number; workingMemory: number },
  ];
  "brain/getSessionHistory": [
    { sessionId: string; episodicLimit?: number; semanticLimit?: number },
    {
      session: any;
      episodic: any[];
      semantic: any[];
      topics: any[];
      token_estimate: number;
      message_count: number;
    },
  ];
  "brain/getMetricsTrend": [
    { hours?: number } | undefined,
    {
      snapshots: Array<{
        id: number;
        timestamp: string;
        avg_response_ms: number;
        success_rate: number;
        db_size_bytes: number;
        memory_count: number;
        memory_tokens_saved?: number;
        c_addr?: number;
        c_use?: number;
      }>;
      period_hours: number;
      avg_response_trend: "improving" | "stable" | "degrading";
      success_rate_trend: "improving" | "stable" | "degrading";
      growth_rate_trend: "stable" | "growing" | "shrinking" | "accelerating";
      compression_trend?: "improving" | "stable" | "degrading";
      addressable_memory_trend?: "improving" | "stable" | "degrading";
    },
  ];
  "context/loadSubmenuItems": [{ title: string }, ContextSubmenuItem[]];
  "context/searchFiles": [
    { query: string; limit?: number },
    ContextSubmenuItem[],
  ];
  "llm/complete": [
    {
      prompt: string;
      completionOptions: LLMFullCompletionOptions;
      title: string;
    },
    string,
  ];
  "llm/listModels": [{ title: string }, string[] | undefined];
  "llm/streamChat": [
    {
      messages: ChatMessage[];
      completionOptions: LLMFullCompletionOptions;
      title: string;
      legacySlashCommandData?: {
        command: SlashCommandDescription;
        input: string;
        contextItems: ContextItemWithId[];
        historyIndex: number;
        selectedCode: RangeInFile[];
      };
    },
    AsyncGenerator<ChatMessage, PromptLog>,
  ];
  streamDiffLines: [
    {
      prefix: string;
      highlighted: string;
      suffix: string;
      input: string;
      language: string | undefined;
      modelTitle: string | undefined;
    },
    AsyncGenerator<DiffLine>,
  ];
  "chatDescriber/describe": [
    {
      selectedModelTitle: string;
      text: string;
    },
    string | undefined,
  ];
  "stats/getTokensPerDay": [
    undefined,
    { day: string; promptTokens: number; generatedTokens: number }[],
  ];
  "stats/getTokensPerModel": [
    undefined,
    { model: string; promptTokens: number; generatedTokens: number }[],
  ];
  "stats/getTokensPerModelWithCost": [
    undefined,
    {
      model: string;
      promptTokens: number;
      generatedTokens: number;
      /** `null` when pricing for the model is unknown. */
      promptCost: number | null;
      completionCost: number | null;
      totalCost: number | null;
      pricingKnown: boolean;
    }[],
  ];
  /** Terminal fix suggestions from ErrorPatternDetector */
  "terminal/getSuggestions": [
    undefined,
    {
      suggestions: Array<{
        command: string;
        errorPattern: string;
        suggestedFix: string;
        confidence: number;
        timestamp: number;
      }>;
    },
  ];
  "terminal/applySuggestion": [
    { command: string; suggestedFix: string },
    { success: boolean },
  ];
  // File changes
  "files/changed": [{ uris?: string[] }, void];
  "files/opened": [{ uris?: string[] }, void];
  "files/created": [{ uris?: string[] }, void];
  "files/deleted": [{ uris?: string[] }, void];
  "files/closed": [{ uris?: string[] }, void];

  "auth/getAuthUrl": [undefined, { url: string }];
  "tools/call": [
    {
      toolCall: ToolCall;
      selectedModelTitle: string;
      viewReadModelTitle?: string | null;
      realTimeSearchModelTitle?: string | null;
      preferredModel?: "chat" | "viewRead" | "realTimeSearch";
      sessionId?: string;
      turnId?: string;
    },
    { contextItems: ContextItem[] },
  ];
  /** Abort in-flight tools/call executions. Session-scoped when `sessionId` is set. */
  "tools/cancel": [
    { sessionId?: string; toolCallId?: string } | undefined,
    void,
  ];
  /**
   * Legacy tool-gate hook. Always allows. Jev does not decide tool calls.
   */
  "jev/gateTool": [
    {
      toolName: string;
      args?: unknown;
      permissionMode?: "acceptEdits" | "fullAuto";
    },
    {
      action: "allow" | "ask" | "deny";
      reason: string;
      source: "jev" | "heuristic";
    },
  ];
  /**
   * Isolate agent edits in a git worktree (Claude EnterWorktree).
   * `enter` creates/reuses; `apply` copies changed files onto the main tree;
   * `discard` removes the worktree; `status` reports current state.
   */
  "agent/worktree": [
    {
      action: "enter" | "apply" | "discard" | "status";
      sessionId?: string;
    },
    {
      ok: boolean;
      error?: string;
      state?: {
        enabled: boolean;
        branch?: string;
        path?: string;
        files: string[];
      } | null;
    },
  ];
  /**
   * Staged review (K-026). While enabled for a session, agent file edits are
   * held in memory. `status` lists them, `diff` returns a unified diff of one
   * file, `apply` writes (all or `fileUris`) to disk, `discard` drops them.
   */
  "agent/review": [
    {
      action: "enable" | "disable" | "status" | "diff" | "apply" | "discard";
      sessionId?: string;
      fileUris?: string[];
    },
    {
      ok: boolean;
      error?: string;
      enabled: boolean;
      files: Array<{
        fileUri: string;
        kind: "create" | "modify" | "delete";
        added: number;
        removed: number;
      }>;
      diff?: string;
      /** Staged before/after text for the editor diff (diff action). null = absent. */
      before?: string | null;
      after?: string | null;
      applied?: string[];
      failed?: Array<{ fileUri: string; error: string }>;
    },
  ];
  /**
   * Background agent jobs panel (Claude Agent view lite).
   * `list` returns shell jobs; `kill` stops a running job; `dismiss` drops a finished one.
   */
  "agent/jobs": [AgentJobsRequest, AgentJobsResponse];
  /**
   * Hooks panel (K-023). `status` returns the configured events and the
   * recent audit log; `clear` empties the log first.
   */
  "agent/hooks": [
    { action: "status" | "clear" | "test"; limit?: number; event?: string },
    {
      events: string[];
      entries: Array<{
        at: number;
        event: string;
        toolName?: string;
        command: string;
        outcome: string;
        durationMs: number;
        detail?: string;
      }>;
    },
  ];
  "clipboardCache/add": [{ content: string }, void];
  /** Department view (ORG-040): board, org chart, and CEO inbox. Read only. */
  "org/board": [undefined, OrgBoardSnapshot];
  /** One artifact by id; ticket ids return the full detail. `null` = unknown. */
  "org/artifact": [{ id: string }, OrgArtifactDetail | null];
  /** Event log after a seq (timeline refresh). */
  "org/events": [{ afterSeq?: number; limit?: number }, OrgEventsResult];
  /** Spend per epic / seat / model (ORG-047). */
  "org/ledger": [undefined, OrgLedgerSummary];
  /** One CEO action, checked by the workflow guards as the `ceo` actor. */
  "org/action": [OrgCeoAction, OrgActionResult];
  /** Department mode send: L0 answers fast_path; otherwise the epic runs in the background. */
  "org/run": [OrgRunRequest, OrgRunResult];
  /** Signed, redacted event-log export to `~/.knoxcoder/org/<project>/exports/` (ORG-105). */
  "org/auditExport": [OrgAuditExportRequest, OrgAuditExportResult];
  /** A red user build or test from the terminal (ORG-111): on-call bisects and reverts when a landing caused it. */
  "org/ticketDiff": [OrgTicketDiffRequest, OrgTicketDiff];
  "org/whyFile": [{ path: string }, { why?: OrgWhyFile; markdown?: string; error?: string }];
  "org/treeRestored": [undefined, { offTree: string[]; backOnTree: string[] }];
  "org/redBuild": [OrgRedBuildRequest, OrgRedBuildResult];
  /** ORG-140: draft a roadmap for the CEO's goal in the background; the adopt decision lands in the inbox. */
  "org/roadmap": [OrgRoadmapRequest, OrgRoadmapResult];
  /** ORG-147: a PRD becomes an epic (RFCs, contracts, tickets, tests, docs, release proposal) in the background. */
  "org/spec": [OrgSpecRequest, OrgSpecResult];
  /** ORG-170: the Department settings tab (org.yaml, charters, paths). Works with the Department off. */
  "org/config": [undefined, OrgConfigSnapshot];
  /** ORG-170: edit org.yaml; refused unless the result is a valid org. */
  "org/configSet": [OrgConfigSetRequest, OrgConfigResult];
  /** ORG-170: copy a shipped or global charter into the workspace as an override. */
  "org/charterCustomize": [{ name: string }, OrgConfigResult & { uri?: string }];
  /** ORG-170: active roadmap and scorecards. `null` = the Department is off or did not load. */
  "org/insights": [undefined, OrgInsights | null];
};
