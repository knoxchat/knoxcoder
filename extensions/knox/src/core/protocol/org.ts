/**
 * Wire types for the Department view (ORG-040).
 *
 * Plain JSON shapes, independent of the zod schemas in `org/types.ts`, so the
 * native GUI (`src/vs/workbench/contrib/knox/common/knoxGuiOrg.ts`) can mirror
 * them without importing core. The GUI only reads: every CEO action goes back
 * to core as an `OrgCeoAction`, and core runs it through the same workflow
 * guards a seat would (contract I-2). The GUI never decides a transition.
 */

export type OrgOracleBadge = "pass" | "fail" | "unverified" | "none";
export type OrgSeatStatus = "idle" | "working" | "waiting" | "parked";

/** Board column order (ticket states), left to right. */
export const ORG_BOARD_COLUMNS = [
  "triaged",
  "needs_design",
  "ready",
  "in_progress",
  "in_review",
  "approved",
  "queued",
  "landed",
  "done",
] as const;
export type OrgBoardColumn = (typeof ORG_BOARD_COLUMNS)[number];

/** Which column a ticket state shows in. `null` = off the board (cancelled). */
export function orgColumnOf(state: string): OrgBoardColumn | null {
  switch (state) {
    case "intake":
    case "triaged":
    case "blocked":
    case "escalated":
      return "triaged";
    case "needs_design":
    case "design_review":
      return "needs_design";
    case "ready":
      return "ready";
    case "in_progress":
    case "changes_requested":
      return "in_progress";
    case "in_review":
      return "in_review";
    case "approved":
    case "qa":
    case "security_review":
      return "approved";
    case "queued":
    case "landing":
      return "queued";
    case "landed":
    case "accepted":
      return "landed";
    case "done":
      return "done";
    default:
      return null;
  }
}

export interface OrgBudgetBar {
  /** Tokens spent (in + out) on this ticket or epic. */
  usedTokens: number;
  /** Allowance, when one is set. */
  allowanceTokens?: number;
  /** Priced spend, when the models have prices. */
  costUsd?: number;
}

export interface OrgBoardCard {
  id: string;
  title: string;
  type: string;
  state: string;
  column: OrgBoardColumn;
  priority: string;
  risk: string;
  estimate?: number;
  assignee?: string;
  /** Team of the assignee seat, or of the owning path; swimlane key. */
  team?: string;
  epicId?: string;
  budget: OrgBudgetBar;
  oracle: OrgOracleBadge;
  acMet: number;
  acTotal: number;
  /** Blockers when blocked, or why it escalated. */
  flag?: "blocked" | "escalated" | "changes_requested";
  updatedAt: number;
}

export interface OrgBoardSeat {
  id: string;
  role: string;
  team?: string;
  tier: string;
  holder: "agent" | "human";
  status: OrgSeatStatus;
  /** Ticket the seat is assigned to and that is in an active state. */
  ticketId?: string;
  model?: string;
  onDemand: boolean;
  background: boolean;
}

export interface OrgBoardTeam {
  id: string;
  name: string;
  lead?: string;
}

export interface OrgBoardEpic {
  id: string;
  title: string;
  state: string;
  budget: OrgBudgetBar;
  tickets: number;
  done: number;
}

export interface OrgInboxItem {
  id: string;
  kind: "decision" | "rfc" | "budget" | "acceptance" | "review";
  title: string;
  from: string;
  /** Decision options (kind `decision`). */
  options?: { id: string; label: string; consequence?: string }[];
  recommendation?: string;
  blocking: string[];
  deadline?: number;
  createdAt: number;
  /** ORG-145 (`review`): the seat a person holds, and the head they review. */
  seat?: string;
  changeRequestId?: string;
  diffHash?: string;
}

export interface OrgBoardSnapshot {
  /** `knoxchat.org.enabled`. When false, the rest is empty. */
  enabled: boolean;
  /** A workspace folder is open and the org loaded. */
  ok: boolean;
  error?: string;
  preset?: string;
  /** Problems in org.yaml or charters (non-fatal ones still load). */
  warnings: string[];
  paused: boolean;
  columns: readonly OrgBoardColumn[];
  teams: OrgBoardTeam[];
  cards: OrgBoardCard[];
  seats: OrgBoardSeat[];
  epics: OrgBoardEpic[];
  inbox: OrgInboxItem[];
  /** Highest event seq the snapshot reflects; use it with `org/events`. */
  seq: number;
}

export interface OrgTimelineEntry {
  seq: number;
  at: number;
  actor: string;
  kind: string;
  id: string;
  op: string;
  reason?: string;
}

export interface OrgReviewView {
  id: string;
  reviewer: string;
  verdict: string;
  /** The review read the change request's current head. */
  current: boolean;
  findings: { file: string; line?: number; severity: string; message: string }[];
  createdAt: number;
}

export interface OrgTestReportView {
  id: string;
  seat: string;
  current: boolean;
  runs: { command: string; passed: boolean; durationMs?: number }[];
  newTests: string[];
  createdAt: number;
}

export interface OrgChangeRequestView {
  id: string;
  author: string;
  branch: string;
  state: string;
  headDiffHash: string;
  diffstat: Record<string, { added: number; removed: number }>;
  oracles: { kind: string; passed: boolean; command?: string }[];
  /** The patch, hash-checked; absent when missing or tampered. Capped. */
  patch?: string;
  patchTruncated?: boolean;
}

export interface OrgLedgerRow {
  id: string;
  seat: string;
  ticketId?: string;
  epicId?: string;
  model: string;
  tokensIn: number;
  tokensOut: number;
  costUsd?: number;
  wallMs: number;
  steps: number;
  oracle?: string;
  at: number;
}

export interface OrgTicketDetail {
  kind: "ticket";
  ticket: {
    id: string;
    title: string;
    type: string;
    state: string;
    priority: string;
    risk: string;
    estimate?: number;
    assignee?: string;
    reporter: string;
    epicId?: string;
    description: string;
    scope: string[];
    deps: string[];
    blockedBy?: string[];
    acceptance: { id: string; text: string; met: boolean; evidence?: string }[];
    createdAt: number;
    updatedAt: number;
  };
  /** States the CEO can move this ticket to right now (guards checked). */
  ceoTransitions: string[];
  timeline: OrgTimelineEntry[];
  changeRequest?: OrgChangeRequestView;
  reviews: OrgReviewView[];
  testReports: OrgTestReportView[];
  ledger: OrgLedgerRow[];
  handoffs: { id: string; from: string; to?: string; reason: string; nextStep: string; createdAt: number }[];
  /** ORG-194: kept rounds and the landing, oldest first. Absent = nothing kept. */
  history?: OrgTicketHistory;
  memos: { id: string; from: string; subject: string; body: string; createdAt: number }[];
}

export interface OrgTicketHistory {
  rounds: { n: number; at: number; seat: string; files: number; passed?: boolean; attempt?: number; reviews: string[] }[];
  landing?: { changeRequestId: string; checkpointId: string; at: number; status: string; reason?: string; cited: number; learned: number; recipe?: string };
}

/** `from` / `to`: a round, or 0 for the state the ticket started from. */
export interface OrgTicketDiffRequest {
  ticketId: string;
  from: number;
  to: number;
}

export interface OrgTicketDiff {
  diff?: string;
  truncated?: boolean;
  error?: string;
}

/** ORG-194: what the records say about one file. */
export interface OrgWhyFile {
  path: string;
  owners: string[];
  landings: {
    ticketId: string;
    title: string;
    epicId?: string;
    changeRequestId: string;
    checkpointId: string;
    at: number;
    status: string;
    reason?: string;
    author?: string;
    reviewers: string[];
    check?: string;
    recipeId?: string;
    learned: { kind: string; text: string; closed: boolean }[];
  }[];
  incidents: { id: string; severity: string; trigger: string }[];
  decisions: { id: string; title: string; adrNumber?: number }[];
}

export interface OrgGenericDetail {
  kind: "artifact";
  artifactKind: string;
  id: string;
  /** The stored row (JSON), redacted. */
  row: unknown;
  timeline: OrgTimelineEntry[];
}

export type OrgArtifactDetail = OrgTicketDetail | OrgGenericDetail;

export interface OrgLedgerGroup {
  key: string;
  tokensIn: number;
  tokensOut: number;
  costUsd?: number;
  wallMs: number;
  steps: number;
  sessions: number;
  redOracles: number;
}

export interface OrgLedgerSummary {
  total: OrgLedgerGroup;
  byEpic: OrgLedgerGroup[];
  bySeat: OrgLedgerGroup[];
  byModel: OrgLedgerGroup[];
  recent: OrgLedgerRow[];
}

/** CEO actions. Each runs through the workflow guards as the `ceo` actor. */
export type OrgCeoAction =
  | { action: "answerDecision"; id: string; optionId?: string; text?: string }
  | { action: "accept"; ticketId: string }
  | { action: "reprioritise"; ticketId: string; priority: "P0" | "P1" | "P2" | "P3" }
  | { action: "pause"; epicId?: string }
  | { action: "resume"; epicId?: string }
  /** ORG-160: continue every open epic that can move, and the ready backlog (after a restart or a kill). */
  | { action: "continue" }
  | { action: "cancel"; ticketId: string; reason?: string }
  | { action: "transition"; ticketId: string; to: string; reason?: string }
  | { action: "comment"; id: string; body: string }
  /** L3 RFCs need the CEO's approval next to the architect's. */
  | { action: "approveRfc"; id: string }
  | { action: "rejectRfc"; id: string }
  /** ORG-106: pause, abort seats, discard in-flight worktrees. Needs `confirm: true`. */
  | { action: "standDown"; confirm: boolean }
  /** ORG-195: take every landing of an epic off the tree. Needs `confirm: true`. */
  | { action: "undoEpic"; epicId: string; confirm: boolean }
  /**
   * ORG-145: a review by the person holding `seat`, bound to the head they read.
   * The same rules as a seat's review: the rule-picked reviewer only, never the author.
   */
  | {
      action: "submitReview";
      seat: string;
      changeRequestId: string;
      diffHash: string;
      verdict: "approve" | "request_changes" | "comment";
      summary?: string;
      findings?: { file: string; line?: number; severity: "blocker" | "major" | "minor" | "nit"; message: string }[];
    };

export interface OrgActionResult {
  ok: boolean;
  error?: string;
  /** Artifact ids the action wrote. */
  changed: string[];
}

export interface OrgEventsResult {
  events: OrgTimelineEntry[];
  seq: number;
}

/** Pushed to the GUI when the org store changes (`org/update`). */
export interface OrgUpdate {
  seq: number;
  /** Artifact ids touched since the last update. */
  ids: string[];
}

/** Department mode send (ORG-045). */
export interface OrgRunRequest {
  message: string;
  /** Session permission mode; seats are refused what it would ask about. */
  permissionMode?: string;
  /** Per-tool settings from the GUI (`allowedWithPermission` tools are refused to seats). */
  toolSettings?: Record<string, "allowedWithPermission" | "allowedWithoutPermission" | "disabled">;
}

/** ORG-105: a signed, redacted export of the event log for a time range (ms timestamps). */
export interface OrgAuditExportRequest {
  from?: number;
  to?: number;
}
export type OrgAuditExportResult = { ok: true; path: string; events: number } | { ok: false; error: string };

/** ORG-111: a red build or test the user ran (TerminalMonitor). On-call decides whether it is an incident. */
export interface OrgRedBuildRequest {
  command: string;
  /** Tail of the terminal output. */
  output: string;
  exitCode?: number | null;
  /** TerminalMonitor's category; only `build` and `test` are considered. */
  category?: string;
}
export type OrgRedBuildResult =
  | { handled: false; reason: string }
  | { handled: true; outcome: string; incidentId?: string; culprit?: string; fixTicket?: string; postmortem?: boolean };

export type OrgRunResult =
  /** L0 by rule: the GUI runs today's single-agent turn instead. */
  | { kind: "fast_path"; level: string; reasons: string[] }
  /** Intake started in the background; the board fills as tickets land. */
  | { kind: "started"; runId: string; level: string; reasons: string[] }
  | { kind: "error"; error: string };

/** ORG-140: the CEO's goal for a period; the Head of Engineering drafts a roadmap the CEO adopts in the inbox. */
export interface OrgRoadmapRequest {
  goal: string;
  /** Period length in weeks (default 13). */
  weeks?: number;
  /** Token cap over every epic the roadmap starts. */
  budgetTokens?: number;
}
export type OrgRoadmapResult = { ok: true; runId: string } | { ok: false; error: string };

/** ORG-147: build a product from a PRD (markdown); the epic runs in the background like `org/run`. */
export interface OrgSpecRequest {
  prd: string;
  permissionMode?: string;
  toolSettings?: OrgRunRequest["toolSettings"];
}
export type OrgSpecResult = { ok: true; runId: string; title: string; requirements: number } | { ok: false; error: string };

// ---------------------------------------------------------------------------
// Department settings tab (ORG-170)

/** One edit to org.yaml. `add` appends to a list; `unset` removes a key (back to the default or the preset). */
export type OrgConfigOp =
  | { op: "set"; path: (string | number)[]; value: unknown }
  | { op: "add"; path: (string | number)[]; value: unknown }
  | { op: "unset"; path: (string | number)[] };

export interface OrgConfigTeam {
  id: string;
  name: string;
  lead?: string;
  owns: string[];
}

/** A seat row as org.yaml has it (`count` not expanded). */
export interface OrgConfigSeat {
  id?: string;
  charter: string;
  team?: string;
  tier?: string;
  model?: string;
  holder: "agent" | "human";
  slaHours?: number;
  budgetTokens?: number;
  onDemand: boolean;
  background: boolean;
  count?: number;
}

export interface OrgConfigCharter {
  name: string;
  description: string;
  role: string;
  tier: string;
  readonly: boolean;
  authority: string[];
  writeScope?: string[];
  model?: string;
  origin: string;
  candidate: boolean;
  uri: string;
  /** Seats that hold this charter. */
  seats: string[];
}

export interface OrgConfigSnapshot {
  /** First workspace folder; undefined = no folder is open. */
  workspace?: string;
  /** Why the Department cannot work in this folder (not a git root, no commit). */
  problem?: string;
  file: { path: string; uri?: string; exists: boolean; hash: string };
  /** org.yaml does not validate; the Department will not run. */
  errors: string[];
  warnings: string[];
  /** Preset in effect. */
  preset: string;
  /** `preset` in org.yaml, which wins over the setting unless it is `auto`. */
  filePreset?: string;
  headcount: { seatsInFlight: number; worktrees: number; background: number };
  headcountCaps: { seatsInFlight: number; worktrees: number; background: number };
  epicTokens: number;
  worktree: { setup?: string; link: string[]; linkDependencies: boolean; trees?: "git" | "checkpoint" };
  riskyPaths: string[];
  builtinRiskyPaths: string[];
  dependencies: {
    allowLicenses: string[];
    denyLicenses: string[];
    builtinAllow: string[];
    builtinDeny: string[];
    auditNpm: boolean;
    auditCargo: boolean;
  };
  models: { low: string[]; mid: string[]; top: string[]; pins: Record<string, string> };
  teamsFromFile: boolean;
  teams: OrgConfigTeam[];
  seatsFromFile: boolean;
  seats: OrgConfigSeat[];
  charters: OrgConfigCharter[];
  paths: { rolesDir: string; globalRolesDir: string; adrDir: string; stateDir?: string };
}

export interface OrgConfigSetRequest {
  /** `file.hash` of the snapshot the edit was made on. */
  hash: string;
  ops: OrgConfigOp[];
}

export type OrgConfigResult = { ok: true; config: OrgConfigSnapshot } | { ok: false; error: string; config?: OrgConfigSnapshot };

export interface OrgScorecardView {
  seat: string;
  role: string;
  tickets: number;
  sessions: number;
  firstPass: { k: number; n: number };
  redOracle: { k: number; n: number };
  reopen: { k: number; n: number };
  reverts: number;
  bounces: number;
  tokens: number;
}

export interface OrgInsights {
  roadmap?: {
    id: string;
    title: string;
    goal: string;
    start: number;
    end: number;
    budgetTokens?: number;
    spentTokens: number;
    /** `state`: planned, the epic's state, or why it was skipped. */
    items: { id: string; title: string; milestone: string; epicId?: string; state: string }[];
  };
  scorecards: OrgScorecardView[];
}

/** The `knoxchat.*` settings the tab edits (read and written by the host). */
export interface OrgHostSettings {
  enabled: boolean;
  preset: string;
  gitHosted: boolean;
  recipeReplay: boolean;
  verifyCommand: string;
}
