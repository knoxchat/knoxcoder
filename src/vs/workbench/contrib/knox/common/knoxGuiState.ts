/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import type { IKnoxGuiContextUsage } from './knoxGuiContextMeter.js';
import type { IKnoxGuiQueuedMessage } from './knoxGuiQueue.js';
import { emptyInputDoc, IKnoxGuiInputBlock } from './knoxGuiInput.js';
import { KnoxGuiOverlay, KnoxGuiRoute, lumpOverlaySectionForPath, knoxGuiRouteFromPath } from './knoxGuiProtocol.js';
import type { IKnoxGuiCheckpointGraphUi } from './knoxGuiCheckpoints.js';
import type { IKnoxOrgConfig, IKnoxOrgHostSettings, IKnoxOrgInsights } from './knoxGuiOrgSettings.js';
import type { IKnoxOrgBoard, IKnoxOrgDetail, IKnoxOrgTicketDiff, IKnoxOrgLedger, KnoxOrgTabId } from './knoxGuiOrg.js';

export type KnoxChatMode = 'agent' | 'edit';
export type KnoxGuiEditStatus = 'not-started' | 'streaming' | 'accepting' | 'accepting:full-diff' | 'done';
export type KnoxPermissionMode = 'acceptEdits' | 'fullAuto';
export type KnoxPermissionDefaultReason = 'saved' | 'setting' | 'default';
export type KnoxGuiLanguage = 'en' | 'zh';
export type KnoxToolStatus = 'generating' | 'generated' | 'calling' | 'done' | 'canceled' | 'errored';
export type KnoxToolSetting = 'allowedWithPermission' | 'allowedWithoutPermission' | 'disabled';
export type KnoxModelRole = 'chat' | 'edit' | 'apply' | 'viewRead' | 'realTimeSearch';
export type KnoxPolicyLevel = 'deny' | 'ask' | 'allow';

/** Monaco/TextMate token rule from host `setTheme`. */
export interface IKnoxGuiThemeRule {
	token?: string;
	foreground?: string;
	background?: string;
	fontStyle?: string;
}

/** Converted VS Code theme payload (`setTheme` data.theme). */
export interface IKnoxGuiVscTheme {
	base?: string;
	inherit?: boolean;
	rules?: IKnoxGuiThemeRule[];
	colors?: Record<string, string>;
}

/** Session is Agent. Cmd+I is a temporary edit overlay that returns here. */
export const KNOX_GUI_DEFAULT_SESSION_MODE: KnoxChatMode = 'agent';
export const DEFAULT_PERMISSION_MODE: KnoxPermissionMode = 'fullAuto';
export const PERMISSION_MODES: KnoxPermissionMode[] = ['acceptEdits', 'fullAuto'];
export const MODEL_ROLES: KnoxModelRole[] = ['chat', 'edit', 'apply', 'viewRead', 'realTimeSearch'];

/** Harness judgments catalog (`jev.model` / `knoxchat.jev.model`). */
export const KNOX_GUI_JEV_MODEL_JEV = 'jev';
export const KNOX_GUI_JEV_MODEL_GEMINI = 'google/gemini-decision-1';
export const KNOX_GUI_JEV_MODELS = [KNOX_GUI_JEV_MODEL_JEV, KNOX_GUI_JEV_MODEL_GEMINI] as const;
export type KnoxGuiJevModelId = (typeof KNOX_GUI_JEV_MODELS)[number];

export function knoxGuiJevModelLabelKey(id: string): 'jevModelJev' | 'jevModelGemini' {
	return id === KNOX_GUI_JEV_MODEL_GEMINI ? 'jevModelGemini' : 'jevModelJev';
}

/** Map a configured System One model id onto the Settings catalog. */
export function knoxGuiJevCatalogId(model: unknown): KnoxGuiJevModelId {
	const id = typeof model === 'string' ? model.trim().toLowerCase() : '';
	if (id.includes('gemini-decision') || id === KNOX_GUI_JEV_MODEL_GEMINI) {
		return KNOX_GUI_JEV_MODEL_GEMINI;
	}
	return KNOX_GUI_JEV_MODEL_JEV;
}

/** Leftover Chat session mode becomes Agent. */
export function knoxGuiNormalizeSessionMode(raw: unknown): KnoxChatMode {
	return raw === 'edit' ? 'edit' : 'agent';
}

export function knoxGuiIsPersistedSessionMode(raw: unknown): raw is KnoxChatMode | 'chat' {
	return raw === 'agent' || raw === 'edit' || raw === 'chat';
}

/** Leftover Ask (`default`) becomes Auto. */
export function knoxGuiNormalizePermissionMode(raw: unknown): KnoxPermissionMode {
	return raw === 'acceptEdits' ? 'acceptEdits' : 'fullAuto';
}

export function knoxGuiIsPersistedPermissionMode(raw: unknown): raw is KnoxPermissionMode | 'default' {
	return raw === 'acceptEdits' || raw === 'fullAuto' || raw === 'default';
}

export function knoxGuiNormalizePermissionReason(raw: unknown): KnoxPermissionDefaultReason {
	if (raw === 'saved' || raw === 'setting') {
		return raw;
	}
	return 'default';
}

export function knoxGuiPermissionModeLabelKey(mode: KnoxPermissionMode): 'permissionModeEdits' | 'permissionModeAuto' {
	return mode === 'acceptEdits' ? 'permissionModeEdits' : 'permissionModeAuto';
}

export function knoxGuiPermissionModeHintKey(mode: KnoxPermissionMode): 'permissionModeEditsHint' | 'permissionModeAutoHint' {
	return mode === 'acceptEdits' ? 'permissionModeEditsHint' : 'permissionModeAutoHint';
}

export function nextPermissionMode(current: KnoxPermissionMode): KnoxPermissionMode {
	const idx = PERMISSION_MODES.indexOf(current);
	return PERMISSION_MODES[(idx + 1) % PERMISSION_MODES.length];
}

export function knoxGuiShowsYoloNotice(state: Pick<IKnoxGuiState, 'permissionMode' | 'permissionNoticeDismissed' | 'history'>): boolean {
	return !state.permissionNoticeDismissed && state.permissionMode === 'fullAuto' && state.history.length === 0;
}

export function nextToolSetting(current: KnoxToolSetting): KnoxToolSetting {
	if (current === 'allowedWithoutPermission') {
		return 'allowedWithPermission';
	}
	if (current === 'allowedWithPermission') {
		return 'disabled';
	}
	return 'allowedWithoutPermission';
}

/** `toolPermissionDefaults.ts` READ_WITHOUT_PERMISSION: auto-approved by the Safe preset. */
export const KNOX_SAFE_READ_TOOL_NAMES = new Set<string>([
	'builtin_read_file', 'builtin_read_currently_open_file', 'builtin_view_subdirectory', 'builtin_glob',
	'builtin_view_repo_map', 'builtin_exact_search', 'builtin_view_diff', 'builtin_lsp', 'builtin_skill',
	'builtin_memory',
	'builtin_await_shell', 'builtin_pty_read', 'builtin_git_status', 'builtin_git_diff', 'builtin_git_log',
	'builtin_git_blame', 'builtin_kconfig', 'builtin_plan',
]);

/**
 * `applyPresetToExistingSettings`: Safe asks for everything except reads;
 * Yolo auto-approves. Settings for tools outside the catalog (custom/HTTP)
 * are kept by Safe and auto-approved by Yolo.
 */
export function knoxGuiApplyToolPreset(current: Record<string, KnoxToolSetting>, tools: readonly { name: string; readonly?: boolean }[], preset: 'safe' | 'yolo'): Record<string, KnoxToolSetting> {
	const next: Record<string, KnoxToolSetting> = {};
	for (const tool of tools) {
		next[tool.name] = preset === 'yolo' || tool.readonly || KNOX_SAFE_READ_TOOL_NAMES.has(tool.name) ? 'allowedWithoutPermission' : 'allowedWithPermission';
	}
	for (const [name, setting] of Object.entries(current)) {
		if (!Object.hasOwn(next, name)) {
			next[name] = preset === 'yolo' ? 'allowedWithoutPermission' : setting;
		}
	}
	return next;
}

export interface IKnoxGuiModel {
	title: string;
	provider?: string;
	model?: string;
	apiKey?: string;
	capabilities?: { tools?: boolean; webSearch?: boolean; images?: boolean; uploadImage?: boolean; reasoning?: boolean };
	supportedParameters?: string[];
}

export interface IKnoxGuiSlashCommand {
	name: string;
	description: string;
	prompt?: string;
}

export interface IKnoxGuiRule {
	title: string;
	body: string;
	source?: 'local' | 'inline' | 'uses';
	uses?: string;
}

export interface IKnoxGuiTool {
	name: string;
	group: string;
	description?: string;
	readonly?: boolean;
	displayTitle?: string;
	wouldLikeTo?: string;
	isCurrently?: string;
	hasAlready?: string;
	faviconUrl?: string;
}

export interface IKnoxGuiToolOutputItem {
	name?: string;
	description?: string;
	content: string;
}

export interface IKnoxGuiContextProvider {
	title: string;
	displayTitle?: string;
	description?: string;
	type?: 'normal' | 'query' | 'submenu';
	renderInlineAs?: string;
	category?: string;
}

export interface IKnoxGuiAskQuestion {
	id: string;
	prompt: string;
	options?: string[];
	allowMultiple?: boolean;
	allowFreeform?: boolean;
}

/** Core `SymbolWithRange` from `context/getSymbolsForFiles`. */
/** Core `ContextItemWithId`, flattened: `uri` is a file uri, `url` a `{type:'url'}` uri. */
export interface IKnoxGuiContextItem {
	name: string;
	content: string;
	provider?: string;
	description?: string;
	uri?: string;
	url?: string;
	icon?: string;
	hidden?: boolean;
}

export interface IKnoxGuiSymbol {
	name: string;
	type: string;
	filepath: string;
	content: string;
	range: { start: { line: number }; end: { line: number } };
}

export interface IKnoxGuiToolCall {
	id: string;
	name: string;
	arguments: string;
	status: KnoxToolStatus;
	output?: string;
	outputItems?: IKnoxGuiToolOutputItem[];
	collapsed?: boolean;
	parsedArgs?: Record<string, unknown>;
	questions?: IKnoxGuiAskQuestion[];
	answers?: Record<string, string>;
	/** Host `tool_ask`: wait for Deny / Always / Approve even when Auto would otherwise run the tool. */
	awaitingApproval?: boolean;
}

export interface IKnoxGuiPromptLogJevTurn {
	source?: string;
	route?: string;
	skill?: string;
	confidence?: number;
	reason?: string;
}

export interface IKnoxGuiPromptLog {
	modelTitle?: string;
	prompt?: string;
	completion?: string;
	jev?: { turn?: IKnoxGuiPromptLogJevTurn };
	usage?: { promptTokens?: number; completionTokens?: number };
}

export interface IKnoxGuiHistoryItem {
	id: string;
	role: 'user' | 'assistant' | 'system' | 'thinking' | 'tool';
	content: string;
	createdAt?: string;
	thinking?: string;
	/** Unset = auto: open only while thinking is the live step (no tools or reply). */
	thinkingCollapsed?: boolean;
	thinkingActive?: boolean;
	thinkingStartAt?: number;
	thinkingEndAt?: number;
	redactedThinking?: string;
	/** Anthropic thinking signature; the thinking block is sent back with it. */
	thinkingSignature?: string;
	toolCalls?: IKnoxGuiToolCall[];
	images?: string[];
	inputDoc?: IKnoxGuiInputBlock[];
	contextItems?: IKnoxGuiContextItem[];
	/** Sent before `content` to the model but not shown (edit-mode multifile prompt). */
	promptPreamble?: string;
	checkpointId?: string;
	error?: string;
	promptLogs?: IKnoxGuiPromptLog[];
	/** Loop held this no-tool reply: oracle still red, or the task plan is still open. */
	hold?: { kind: 'oracle'; errors: number } | { kind: 'plan'; remaining: number };
}

export interface IKnoxGuiSessionTab {
	id: string;
	title: string;
	sessionId?: string;
}

export interface IKnoxGuiHistorySession {
	id: string;
	title: string;
	date: string;
	workspaceDirectory?: string;
	/** K-043: shown in its own group at the top of the history list. */
	pinned?: boolean;
	/** K-043: text around a content-search match, shown under the title. */
	snippet?: string;
}

export interface IKnoxGuiConfigError {
	fatal: boolean;
	message: string;
}

export type KnoxGitFileStatus = 'modified' | 'added' | 'deleted' | 'renamed' | 'untracked';
export type KnoxTaskPlanStepStatus = 'pending' | 'in_progress' | 'done' | 'skipped';
export type KnoxAutonomousStatus = 'idle' | 'running' | 'completed' | 'cancelled';
export type KnoxCompactionMethod = 'heuristic' | 'llm' | 'none';

export interface IKnoxGuiGitDiffFile {
	filename: string;
	filepath: string;
	displayPath: string;
	uri: string;
	additions: number;
	deletions: number;
	fileType: string;
	isBinary: boolean;
	status: KnoxGitFileStatus;
}

export interface IKnoxGuiBackgroundJob {
	id: string;
	/** `seat`: a Department seat session (ORG-046). */
	kind?: 'shell' | 'task' | 'bg' | 'seat';
	title: string;
	status: 'running' | 'exited' | 'killed' | 'failed' | 'merged' | 'discarded';
	startedAt?: number;
	endedAt?: number;
	exitCode?: number;
	detail?: string;
	output?: string;
}

export interface IKnoxGuiTaskPlanStep {
	id: string;
	title: string;
	status: KnoxTaskPlanStepStatus;
	activity?: string;
	live?: boolean;
}

export interface IKnoxGuiTaskPlan {
	title: string;
	steps: IKnoxGuiTaskPlanStep[];
	remaining: number;
	doneCount: number;
	current?: IKnoxGuiTaskPlanStep;
	updating: boolean;
	fingerprint: string;
}

export interface IKnoxGuiCompaction {
	tokensSaved: number;
	originalMessageCount: number;
	compactedMessageCount: number;
	summarized?: boolean;
	deduplicated?: boolean;
	summarizationMethod?: KnoxCompactionMethod;
	summaryText?: string;
}

export interface IKnoxGuiInjectedMemory {
	id: number | null;
	kind: string;
	title: string;
	reason: string;
	category?: string;
	score?: number;
	pinned?: boolean;
	evidence?: string[];
}

export interface IKnoxGuiAutonomous {
	iteration: number;
	max?: number;
	status: KnoxAutonomousStatus;
	goal?: string;
}

export interface IKnoxGuiFindState {
	open: boolean;
	query: string;
	caseSensitive: boolean;
	regex: boolean;
	current: number;
	total: number;
	matchIndexes: number[];
}

/** K-026 staged review: agent file edits held in the host until the user applies them. */
export interface IKnoxGuiReviewFile {
	fileUri: string;
	kind: 'create' | 'modify' | 'delete';
	added: number;
	removed: number;
}

export interface IKnoxGuiReview {
	enabled: boolean;
	busy: boolean;
	files: IKnoxGuiReviewFile[];
	/** File whose diff is expanded, with its unified diff text. */
	openFileUri?: string;
	openDiff?: string;
	error?: string;
}

/** K-023 hooks panel: configured lifecycle events and the recent audit log. */
export interface IKnoxGuiHookEntry {
	at: number;
	event: string;
	toolName?: string;
	command: string;
	outcome: string;
	durationMs: number;
	detail?: string;
}

export interface IKnoxGuiHooks {
	open: boolean;
	events: string[];
	entries: IKnoxGuiHookEntry[];
}

export interface IKnoxGuiWorktree {
	enabled: boolean;
	busy: boolean;
	branch?: string;
	path?: string;
	files: string[];
	error?: string;
}

export interface IKnoxGuiSuggestItem {
	id: string;
	label: string;
	description?: string;
	section?: string;
	insertText?: string;
	itemType?: string;
	query?: string;
	icon?: string;
	providerType?: 'normal' | 'query' | 'submenu';
	providerCategory?: string;
	providerTitle?: string;
	renderInlineAs?: string;
	score?: number;
	bookmarked?: boolean;
	recent?: boolean;
	slashSource?: 'builtin' | 'prompt';
	truncated?: boolean;
	truncatedCount?: number;
}

export interface IKnoxGuiApplyState {
	streamId: string;
	filepath?: string;
	status: string;
	numDiffs?: number;
}

export interface IKnoxGuiCheckpointNode {
	id: string;
	description: string;
	created: string;
	kind: string;
	branchId?: string;
	tags: string[];
	shortId: string;
	pinned: boolean;
	changedPaths: string[];
	renamedFrom?: Record<string, string>;
	sessionId?: string;
	conversationContext?: { role: string; messageContent: string };
	parents: string[];
	fileChanges: { added: number; modified: number; deleted: number };
	workingTree?: boolean;
	// allow-any-unicode-next-line
	/** `getCheckpointTimeline` `isIncremental`: shown as a Δ badge on timeline cards. */
	isIncremental?: boolean;
	deltaDepth?: number;
	timelineRisk?: 'Low' | 'Medium' | 'High' | 'Critical';
}

export interface IKnoxGuiCheckpointBranch {
	id: string;
	name: string;
	headCheckpointId: string;
	isActive: boolean;
	color?: string;
}

export type KnoxCheckpointPanelTab = 'graph' | 'checkpoints' | 'timeline' | 'analysis' | 'share' | 'configuration' | 'dashboard';
export type KnoxCheckpointDialog = 'restore' | 'compare' | null;

export interface IKnoxGuiRestorePreviewFile {
	relativePath: string;
	action: 'overwrite' | 'create' | 'delete';
	additions: number;
	deletions: number;
	hunkCount: number;
}

export interface IKnoxGuiRestorePreview {
	checkpointId: string;
	description: string;
	modified: number;
	added: number;
	deleted: number;
	files: IKnoxGuiRestorePreviewFile[];
	writePaths: string[];
	extraPaths: string[];
	skippedFiles: Array<{ path: string; reason: string }>;
}

export interface IKnoxGuiCheckpointDiffFile {
	relativePath: string;
	status: 'added' | 'deleted' | 'modified' | 'unchanged' | 'renamed' | 'copied';
	oldPath?: string;
	oldContent: string | null;
	newContent: string | null;
	oldEncoding?: string;
	newEncoding?: string;
	isBinary: boolean;
	additions: number;
	deletions: number;
}

export interface IKnoxGuiCheckpointDiff {
	oldCheckpoint: { id: string; description: string; created: string };
	newCheckpoint: { id: string; description: string; created: string };
	files: IKnoxGuiCheckpointDiffFile[];
}

export interface IKnoxGuiCheckpointConfig {
	maxCheckpoints: number;
	retentionDays: number;
	maxStorageBytes: number;
	maxFilesPerCheckpoint: number;
	maxFileSizeBytes: number;
	captureBinaryFiles: boolean;
	enableCompression: boolean;
	encryptAtRest: boolean;
	enableAutoCheckpoints: boolean;
	trackedExtensions: string[];
	autoCleanup: boolean;
	cleanupIntervalHours: number;
	autoEnabled: boolean;
	autoMinIntervalMs: number;
	autoFileChangeThreshold: number;
	autoShowNotifications: boolean;
}

export interface IKnoxGuiRecipeMetrics {
	attempts: number;
	applied: number;
	failedVerify: number;
	reverted: number;
	llmCallsAvoided: number;
	tokensSaved: number;
	wrongApplyRate: number;
	slotReplays?: number;
	nearMisses?: number;
	skips?: number;
	skipReasons?: Record<string, number>;
	projectCount?: number;
	globalCount?: number;
}

export interface IKnoxGuiCheckpointDashboard {
	currentStorage?: { totalBytes: number; checkpointCount: number; blobCount?: number };
	storageHistory: Array<{ timestamp: string; totalBytes: number; checkpointCount: number }>;
	creationFrequency: Array<{ bucket: string; count: number }>;
	restorationEvents: Array<{ timestamp: string; checkpointId: string; success: boolean; durationMs: number; filesRestored: number; filesFailed: number; error?: string }>;
	aiSessionMetrics: Array<{ sessionId: string; startedAt: string; filesChanged: number; linesAdded?: number; linesDeleted?: number; checkpointsCreated: number; rollbacks?: number; durationSeconds: number }>;
	recipeMetrics?: IKnoxGuiRecipeMetrics;
	summary: {
		totalCheckpointsCreated: number;
		totalRestorations: number;
		restorationSuccessRate: number;
		avgCreationTimeMs: number;
		totalAiSessions: number;
		avgChangesPerSession: number;
		totalRollbacks: number;
	};
}

export interface IKnoxGuiCheckpointAnalysis {
	checkpointId: string;
	generatedDescription: string;
	riskAssessment: { level: 'Low' | 'Medium' | 'High' | 'Critical'; score: number; factors: Array<{ category: string; description: string; weight: number; affectedFiles: string[] }>; recommendations: string[] };
	impactAnalysis: { affectedFeatures: Array<{ name: string; impactLevel: string; changedFiles: string[] }>; affectedLayers: string[]; scope: string; uniqueDirectories?: number; testFilesChanged?: boolean; linesAdded?: number; linesDeleted?: number };
	counts?: { changed: number; created?: number; deleted?: number; modified?: number; tests?: number; config?: number; lockfile?: number };
	groupingSuggestion?: IKnoxGuiCheckpointAnalysisGroup;
}

export interface IKnoxGuiCheckpointAnalysisGroup {
	groupName: string;
	rationale: string;
	confidence: number;
	checkpointIds: string[];
	kind?: string;
}

export interface IKnoxGuiCheckpointShareBundle {
	id: string;
	description: string;
	sharedAt: string;
	checkpointCount: number;
	checkpointIds: string[];
	filePath: string;
	sharedBy: string;
	machineId: string;
	exists: boolean;
}

export interface IKnoxGuiCheckpointAuditRecord {
	id: string;
	timestamp: string;
	userId: string;
	machineId: string;
	action: string;
	resourceType: string;
	resourceId: string;
	outcome: string;
	details: string;
}

export interface IKnoxGuiMemoryItem {
	id: string;
	title: string;
	content?: string;
	pinned?: boolean;
	category?: string;
	keywords?: string;
	importance?: number;
	retrievalCount?: number;
	tier?: string;
	createdAt?: string;
	lastAccessedAt?: string;
	sourceSessionId?: string;
}

export interface IKnoxGuiMemoryDashboard {
	totalSessions: number;
	totalEpisodic: number;
	totalSemantic: number;
	totalEntities: number;
	totalEdges: number;
	totalAssociations?: number;
	totalPatterns?: number;
	totalProcedures?: number;
	totalTags?: number;
	totalCollections?: number;
	dbSizeBytes?: number;
	healthScore?: number;
	healthGrade?: string;
	healthStatus?: string;
	healthIssues?: string[];
	healthRecommendations?: string[];
	activePhase?: string;
	phaseCounts?: Record<string, number>;
	cycleInvariantMet?: boolean;
	tierCounts?: Record<string, number>;
	categoryCounts?: Record<string, number>;
	entityTypeCounts?: Record<string, number>;
	oldestMemory?: string;
	newestMemory?: string;
	graphMaxEntities?: number;
	graphChannelSize?: number;
	graphIsCapacity?: boolean;
	graphCapUtilization?: number;
	graphAtCap?: boolean;
	graphTotalEntities?: number;
	graphTotalEdges?: number;
	graphMaxDepth?: number;
	graphDepthDecayGamma?: number;
	graphPprAlpha?: number;
	graphPprEpsilon?: number;
	sessions?: IKnoxGuiMemorySession[];
	consolidation?: IKnoxGuiMemoryConsolidation;
	/** Semantic/episodic items injected on the last pre-turn (T6). */
	lastInject?: IKnoxGuiInjectedMemory[];
}

export interface IKnoxGuiEffectiveContext {
	cAddr: number;
	cUse?: number;
	w?: number;
	recRolling?: number;
	/** H_0.85 in days when a horizon bench has published it (MEM-41). */
	answerableHorizon?: number;
	/** A1 sigma = mean_q N_q / N (MEM-42). */
	sigma?: number;
	/** A2 eps_B. `null` = n/a — flat FTS. */
	epsilonB?: number | null;
	epsilonBNote?: string;
	/** A3 eps_S budget miss (MEM-42). */
	epsilonS?: number;
	/** A1 eps_O scope miss (MEM-76). */
	epsilonOmega?: number;
	/** Rec_W against G_W(q). */
	recW?: number;
	theoremHeld?: boolean;
	activeWindowTokens?: number;
	lastContextTokensUsed?: number;
	workingMemoryBudget?: number;
	contextMaxTokens?: number;
	windowUtilization?: number;
	memoryTokensSaved?: number;
	graphEntityCount?: number;
	graphChannelSize?: number;
	graphRole?: 'channel';
	graphIsCapacity?: boolean;
	graphMaxEntities?: number;
	graphCapUtilization?: number;
	graphPprAlpha?: number;
	graphPprEpsilon?: number;
	tierTokens?: Record<string, number>;
	compressionRatios?: Record<string, number>;
	levels: Array<{
		id: string;
		name: string;
		tokens: number;
		ratio?: number;
		effectiveTokens?: number;
		role?: 'buffer' | 'store';
		inCAddr?: boolean;
		lifetime?: 'turn' | 'call' | 'session' | 'stored';
	}>;
}

export interface IKnoxGuiMemoryConsolidation {
	totalRuns: number;
	lastRunAt?: string;
	avgDurationMs: number;
	lastSubPhases?: Record<string, number>;
}

export interface IKnoxGuiMetricsTrend {
	response?: string;
	success?: string;
	growth?: string;
	compression?: string;
	addressableMemory?: string;
	periodHours?: number;
	snapshots?: Array<{
		avgResponseMs: number;
		successRate: number;
		memoryCount: number;
		cAddr?: number;
		cUse?: number;
		tokensSaved?: number;
	}>;
}

export interface IKnoxGuiMemoryPhaseStatus {
	activePhase?: string;
	phaseCounts: Record<string, number>;
	cycleInvariantMet?: boolean;
	budgetInvariantMet?: boolean;
	reachabilityInvariantMet?: boolean;
	losslessnessInvariantMet?: boolean;
	freshnessInvariantMet?: boolean;
	erasureInvariantMet?: boolean;
	backgroundSleepActive?: boolean;
	lastCompleted?: string;
}

export interface IKnoxGuiMemoryReviewDue {
	memoryId: string;
	title: string;
	category?: string;
	overdue?: boolean;
	currentRetention?: number;
}

export interface IKnoxGuiEbbinghausStats {
	reviewDueCount: number;
	avgRetention: number;
	lambda?: number;
}

export interface IKnoxGuiRecipeSettings {
	enabled: boolean;
	autoReplay: 'off' | 'ask' | 'exact' | 'adapt';
	selfImprove: boolean;
}

/** `knoxchat.memoryBrain.enabled` / `workspaceEnabled`. */
export interface IKnoxGuiMemoryBrainSettings {
	enabled: boolean;
	workspaceEnabled: boolean;
}

/** Last recipe capture attempt from `knox/recipeList` (explains an empty Recipes tab). */
export interface IKnoxGuiMemoryRecipeCapture {
	captured: boolean;
	created?: boolean;
	recipeId?: string;
	title?: string;
	status?: IKnoxGuiMemoryRecipe['status'];
	reason?: string;
	at?: string;
}

/** Last turn's recipe matcher decision (near-miss and skip are inspectable). */
export interface IKnoxGuiMemoryRecipeMatch {
	mode: 'exact' | 'adapt' | 'suggest' | 'generate';
	why: string;
	title?: string;
	score?: number;
	replayable: boolean;
	at?: string;
}

export interface IKnoxGuiMemoryRecipeSlot {
	name: string;
	kind: string;
	examples?: string[];
}

export interface IKnoxGuiMemoryRecipePrecondition {
	kind: string;
	value: string;
}

export interface IKnoxGuiMemoryRecipeStep {
	kind: string;
	path?: string;
	command?: string;
}

/** MC-70 / P5: a row of the Memory "Recipes" tab (mirrors the host's `RecipeListItem`). */
export interface IKnoxGuiMemoryRecipe {
	id: string;
	title: string;
	status: 'candidate' | 'verified' | 'quarantined' | 'retired';
	scope: 'project' | 'global';
	uses: number;
	ok: number;
	reverted: number;
	failedVerify: number;
	files: number;
	oracleKind?: string;
	oracleCommand?: string;
	sourceCheckpointIds: string[];
	lastReplayedAt?: string;
	updatedAt?: string;
	/** Host: verified with enough clean replays to offer "Promote to skill". */
	skillEligible?: boolean;
	intentText?: string;
	intentFingerprint?: string;
	familyId?: string;
	slots?: IKnoxGuiMemoryRecipeSlot[];
	slotValues?: Record<string, string>;
	preconditions?: IKnoxGuiMemoryRecipePrecondition[];
	steps?: IKnoxGuiMemoryRecipeStep[];
	memoryId?: number;
	sourceSessionId?: string;
	pinned?: boolean;
	notes?: string;
	captureCount?: number;
}

export interface IKnoxGuiMemorySession {
	id: string;
	title: string;
	updatedAt?: string;
	messageCount?: number;
	summary?: string;
	isActive?: boolean;
}

export interface IKnoxGuiMemorySessionHistory {
	sessionId: string;
	episodic: Array<{ id?: string; role?: string; content: string }>;
	semantic: Array<{ id?: string; title?: string; category?: string; content: string }>;
	topics?: string[];
	tokenEstimate?: number;
	messageCount?: number;
}

export interface IKnoxGuiMemoryBacklogMatch {
	id: string;
	kind: 'episodic' | 'semantic';
	title?: string;
	content: string;
	sessionId?: string;
	category?: string;
	role?: string;
}

export interface IKnoxGuiMemoryGraphStats {
	totalEntities: number;
	totalEdges: number;
	entityTypes: Record<string, number>;
	maxEntities?: number;
	channelSize?: number;
	isCapacity?: boolean;
	capUtilization?: number;
	atCap?: boolean;
	maxDepth?: number;
	depthDecayGamma?: number;
	pprAlpha?: number;
	pprEpsilon?: number;
}

export interface IKnoxGuiMemoryGraphExplore {
	centerId?: number;
	centerName?: string;
	centerDescription?: string;
	entities: IKnoxGuiMemoryGraphEntity[];
	edges: IKnoxGuiMemoryGraphEdge[];
	depthReached?: number;
	entityDepths?: Record<string, number>;
}

export interface IKnoxGuiMemoryGraphEntity {
	id: number;
	name: string;
	entityType: string;
	description?: string;
	mentionCount: number;
	edgeCount?: number;
}

export interface IKnoxGuiMemoryGraphEdge {
	id: number;
	source: number;
	target: number;
	relationship: string;
	weight: number;
}

export interface IKnoxGuiPolicy {
	paths: string;
	commands: string;
	externalDirectory: KnoxPolicyLevel;
	sandboxDestructive: boolean;
}

export interface IKnoxGuiPromptDraft {
	name: string;
	description: string;
	prompt: string;
	/** True when SquarePen opened an existing slash prompt (`AddPromptDialog.existingPrompt`). */
	existing?: boolean;
}

export function knoxGuiIsDedicatedEditor(state: { lockedRoute?: KnoxGuiRoute }): boolean {
	return state.lockedRoute === KnoxGuiRoute.History
		|| state.lockedRoute === KnoxGuiRoute.Memory
		|| state.lockedRoute === KnoxGuiRoute.CheckpointGraph
		|| state.lockedRoute === KnoxGuiRoute.Config
		|| state.lockedRoute === KnoxGuiRoute.Department;
}

/** Session the "This session" checkpoint filter uses: the mirrored chat session in the Checkpoint Graph editor. */
export function knoxGuiCheckpointSessionId(state: Pick<IKnoxGuiState, 'lockedRoute' | 'sessionId' | 'checkpointChatSessionId'>): string {
	return state.lockedRoute === KnoxGuiRoute.CheckpointGraph ? state.checkpointChatSessionId : state.sessionId;
}

export function withLockedEditorRoute(state: IKnoxGuiState): IKnoxGuiState {
	if (!knoxGuiIsDedicatedEditor({ lockedRoute: state.lockedRoute })) {
		return state;
	}
	return { ...state, route: state.lockedRoute!, overlay: null };
}

export interface IKnoxGuiRecipeSlot {
	name: string;
	kind: string;
	value?: string;
	examples?: string[];
	filled: boolean;
	source?: 'message' | 'extra' | 'default';
}

export interface IKnoxGuiRecipeFile {
	path: string;
	action: string;
	included: boolean;
	extra?: boolean;
}

export interface IKnoxGuiRecipeCompose {
	recipes: { id: string; title: string; paths: string[] }[];
	why: string;
}

/** Mirrors `RecipeDecisionEvent` from the extension (MC-24). */
export interface IKnoxGuiRecipeDecision {
	mode: 'exact' | 'adapt' | 'suggest' | 'generate';
	why: string;
	needsConfirmation: boolean;
	recipe?: { id: string; title: string; uses: number; reverts: number; score: number; skillEligible?: boolean };
	matches?: { id: string; title: string; score: number; replayable: boolean }[];
	/** Pre-replay checkpoint; present only after a replay applied files. */
	undoCheckpointId?: string;
	/** `exact` + `ask`: what a replay would change (MC-35). */
	preview?: string;
	/** Host auto-replay result (MC-30). */
	replay?: { status: 'applied' | 'refused' | 'drifted' | 'failed_verify' | 'failed_apply'; appliedPaths: string[]; reason?: string };
	/** GUI only: the preview card is waiting for Apply / Skip. */
	awaitingChoice?: boolean;
	/** GUI only: outcome line of "Promote to skill" (MC-42). */
	skillResult?: string;
	/** `tab` is Recipes-tab Preview/Replay (T5); `turn` is `knox/startTurn`. */
	source?: 'turn' | 'tab';
	/** Parameterized exact: values the user can edit before Apply. */
	slots?: IKnoxGuiRecipeSlot[];
	/** Files this apply would touch; uncheck for a one-off partial apply. Extra adapt files start unchecked. */
	files?: IKnoxGuiRecipeFile[];
	/** Disjoint recipes to run in sequence. */
	compose?: IKnoxGuiRecipeCompose;
	/** Adapt `what-if/*` branch, set after an adapt replay applied files. */
	whatIfBranch?: string;
}

export interface IKnoxGuiState {
	route: KnoxGuiRoute;
	/** Memory / Checkpoint Graph editors pin this so chat setup cannot steal the pane. */
	lockedRoute?: KnoxGuiRoute;
	overlay: KnoxGuiOverlay;
	providerName?: string;
	language: KnoxGuiLanguage;
	input: string;
	inputDoc: IKnoxGuiInputBlock[];
	inputFocused: boolean;
	sessionId: string;
	sessionTitle: string;
	history: IKnoxGuiHistoryItem[];
	isStreaming: boolean;
	isLoadingHistory: boolean;
	mode: KnoxChatMode;
	permissionMode: KnoxPermissionMode;
	/** Why this session started in Auto/Edits. Not persisted. */
	permissionDefaultReason?: KnoxPermissionDefaultReason;
	/** Plan-mode toggle: read-only explore + builtin_plan until Execute. */
	planMode: boolean;
	/** This user turn came from Execute plan (command-only recipes allowed). */
	executePlanTurn: boolean;
	modelTitle?: string;
	models: IKnoxGuiModel[];
	modelsByRole: Record<KnoxModelRole, IKnoxGuiModel[]>;
	selectedModelByRole: Partial<Record<KnoxModelRole, string>>;
	slashCommands: IKnoxGuiSlashCommand[];
	bookmarkedSlash: string[];
	rules: IKnoxGuiRule[];
	tools: IKnoxGuiTool[];
	toolSettings: Record<string, KnoxToolSetting>;
	toolGroupExcluded: string[];
	sessionToolAllowlist: string[];
	contextProviders: IKnoxGuiContextProvider[];
	defaultContext: string[];
	recentSlash: string[];
	profileId?: string;
	profileType?: string;
	yamlRules?: unknown[];
	showSessionTabs: boolean;
	/** Dedicated Settings page: General, Models, Tools, Prompts, Rules, or Department. */
	settingsTab: 'general' | 'models' | 'tools' | 'prompts' | 'rules' | 'department';
	fontSize: number;
	/** Converted TextMate/Monaco theme from host `setTheme`. */
	vscTheme?: IKnoxGuiVscTheme;
	/** CSS vars from host `setColors` plus `theme.colors` (`--vscode-editor-background`, …). */
	vscColors: Record<string, string>;
	/** hljs class → color from `setTheme` rules (VscTheme). */
	vscTokenColors: Record<string, string>;
	webSearchEnabled: boolean;
	webSearchSupported: boolean;
	imagesSupported: boolean;
	toolsSupported: boolean;
	/** `shouldShowThinkingPlaceholder` for the selected chat model. */
	thinkingPlaceholder: boolean;
	reasoningEffort?: string;
	reasoningEfforts: string[];
	codeWrap: boolean;
	codeBlockToolbarPosition: 'top' | 'bottom';
	showChatScrollbar: boolean;
	autoNameSessionTitles: boolean;
	markdownFormatting: boolean;
	agentProfile: string;
	agentMaxSteps: number;
	agentDoomLoopThreshold: number;
	agentViewSubdirectoryMaxFiles: number;
	jevEnabled: boolean;
	/** Catalog id for harness judgments: `jev` or `google/gemini-decision-1`. */
	jevModel: KnoxGuiJevModelId;
	/** MC-72: `knoxchat.recipes.*` / `knoxchat.selfImprove.enabled`, read from and written to the host settings. */
	recipeSettings: IKnoxGuiRecipeSettings;
	/** `knoxchat.memoryBrain.enabled` / `workspaceEnabled`. */
	memoryBrainSettings: IKnoxGuiMemoryBrainSettings;
	policy: IKnoxGuiPolicy;
	dialogMessage?: string;
	configError: IKnoxGuiConfigError[];
	historySessions: IKnoxGuiHistorySession[];
	historyQuery: string;
	/** K-043: session ids pinned by the user (profile storage). */
	pinnedSessionIds: string[];
	/** K-043: session id -> snippet for the current history query, from the host's content search. */
	historyContentHits: Record<string, string>;
	historySelected: string[];
	historySelectionMode: boolean;
	historyConfirmDelete: boolean;
	promptPath: string;
	pendingFiles: { filepath: string; numDiffs: number; selected: boolean }[];
	tabs: IKnoxGuiSessionTab[];
	activeTabId: string;
	compaction?: IKnoxGuiCompaction;
	worktree: IKnoxGuiWorktree;
	review: IKnoxGuiReview;
	hooks: IKnoxGuiHooks;
	backgroundJobs: IKnoxGuiBackgroundJob[];
	jobsPanelOpen: boolean;
	/** Department view (ORG-041 to ORG-047). `orgBoard` undefined = not loaded yet. */
	orgTab: KnoxOrgTabId;
	orgBoard?: IKnoxOrgBoard;
	orgLoading: boolean;
	orgSelectedId?: string;
	orgDetail?: IKnoxOrgDetail;
	/** ORG-194: the round diff on screen. */
	orgTicketDiff?: IKnoxOrgTicketDiff;
	orgDetailLoading: boolean;
	orgLedger?: IKnoxOrgLedger;
	orgEpicFilter?: string;
	/** Last CEO action refusal (guard reason), shown as a banner until the next action. */
	orgActionError?: string;
	orgActionBusy: boolean;
	/** Settings → Department (ORG-170). `undefined` = not loaded yet. */
	orgSettings?: IKnoxOrgHostSettings;
	orgConfig?: IKnoxOrgConfig;
	orgInsights?: IKnoxOrgInsights;
	orgConfigLoading: boolean;
	/** Why the last edit was refused; `field` is the control it belongs to. */
	orgConfigError?: { message: string; field?: string };
	orgConfigNotice?: string;
	/** Composer Department mode (ORG-045): the next send goes to intake, not a plain turn. */
	departmentMode: boolean;
	taskPlan: IKnoxGuiTaskPlanStep[];
	autonomous?: IKnoxGuiAutonomous;
	injectedMemories: IKnoxGuiInjectedMemory[];
	memoryMode: string;
	gitDiffFiles: IKnoxGuiGitDiffFile[];
	find: IKnoxGuiFindState;
	mentionOpen: boolean;
	slashOpen: boolean;
	suggestItems: IKnoxGuiSuggestItem[];
	suggestQuery: string;
	suggestSelected: number;
	suggestSubmenu?: string;
	suggestSubmenuTitle?: string;
	suggestLoading: boolean;
	/** Query provider whose query box is open in the `@` picker. */
	suggestQueryItem?: IKnoxGuiSuggestItem;
	/** `#` picker in edit mode: picks go to code-to-edit instead of chips. */
	suggestCodeToEdit: boolean;
	contextItems: IKnoxGuiContextItem[];
	codeToEdit: { filepath: string; contents?: string; range?: { start: { line: number; character?: number }; end: { line: number; character?: number } } }[];
	editStatus: KnoxGuiEditStatus;
	editPreviousInputs: string[];
	editFileAfterEdit?: string;
	/** Session tab to restore after Cmd+I edit. Never persisted. */
	editReturnMode?: KnoxChatMode;
	images: { name: string; imageUrl: string }[];
	historicalImages: string[];
	editingUserIndex?: number;
	isGatheringContext: boolean;
	addFileOpen: boolean;
	applyStates: IKnoxGuiApplyState[];
	streamError?: { message: string; statusCode?: number; kind?: string; provider?: string; model?: string; tokens?: number; costLabel?: string };
	agentMeterOpen: boolean;
	toolLoopSteps: number;
	oauthStatus?: string;
	oauthHandle?: string;
	oauthConnected: boolean;
	oauthError?: string;
	openrouterOauthStatus?: string;
	openrouterOauthHandle?: string;
	openrouterOauthConnected: boolean;
	openrouterOauthError?: string;
	openrouterOauthKeyHash?: string;
	addModelRole?: KnoxModelRole;
	/** Catalog provider tab in Settings > Models. Isolated from KnoxStudio OAuth. */
	addModelModalProvider: 'knoxchat' | 'openrouter';
	addModelSelectedModel?: string;
	addModelDraft: Record<string, string>;
	/** Model-picker Add Model assigns chat+edit+apply, matching original `#bulkAddMode`. */
	addModelBulk: boolean;
	knoxChatModels: Array<{
		title: string;
		description?: string;
		model: string;
		contextLength: number;
		category?: string;
		maxTokens?: number;
		supportsTools?: boolean;
		supportsReasoning?: boolean;
		supportsWebSearch?: boolean;
		supportsImageOutput?: boolean;
		modalities?: string[];
		pricing?: { promptPer1k: number; completionPer1k: number };
		supportedParameters?: string[];
	}>;
	knoxChatModelsLoading: boolean;
	openrouterModels: Array<{
		title: string;
		description?: string;
		model: string;
		contextLength: number;
		category?: string;
		maxTokens?: number;
		supportsTools?: boolean;
		supportsReasoning?: boolean;
		supportsWebSearch?: boolean;
		supportsImageOutput?: boolean;
		modalities?: string[];
		pricing?: { promptPer1k: number; completionPer1k: number };
		supportedParameters?: string[];
	}>;
	openrouterModelsLoading: boolean;
	openrouterSelectedModel?: string;
	batchApplying: boolean;
	memoryTab: string;
	/** Editor-panel Memory (`MemoryPanelPage.tsx`) paints nothing until the saved tab is read. */
	memoryTabHydrated: boolean;
	memoryQuery: string;
	memoryFilterCategory: string;
	memoryFilterTier: string;
	memoryFilterPinned: 'all' | 'pinned' | 'unpinned';
	memorySortBy: 'recent' | 'importance' | 'accessed';
	memoryHasMore: boolean;
	memoryBusy: boolean;
	memoryOverviewLoading: boolean;
	memoryConsolidating: boolean;
	memoriesLoading: boolean;
	memoriesLoadingMore: boolean;
	memoryBrowserBusy: boolean;
	memoryBrowserError?: { key: string; count?: number };
	memoryBrowserNotice?: { key: string; count?: number };
	memorySessionsLoading: boolean;
	memorySessionHistoryLoading: boolean;
	memoryBacklogSearching: boolean;
	memorySessionError?: string;
	memoryGraphLoading: boolean;
	memoryGraphLoadingMore: boolean;
	memoryGraphError?: string;
	/** `MemorySettings.tsx` `loading`: first config fetch. */
	memoryConfigLoading: boolean;
	/** Config key whose saved checkmark is visible (2 s). */
	memorySavedKey?: string;
	/** `healthAction`: the settings action whose button spins. */
	memorySettingsAction?: string;
	/** `actionResult`: translated result line, auto-dismissed. */
	memorySettingsResult?: { type: 'success' | 'error'; message: string };
	memoryActionMessage?: string;
	memoryDashboard?: IKnoxGuiMemoryDashboard;
	memoryEffectiveContext?: IKnoxGuiEffectiveContext;
	memoryMetricsTrend?: IKnoxGuiMetricsTrend;
	memoryPhaseStatus?: IKnoxGuiMemoryPhaseStatus;
	memoryReviewDue: IKnoxGuiMemoryReviewDue[];
	memoryEbbinghausStats?: IKnoxGuiEbbinghausStats;
	memories: IKnoxGuiMemoryItem[];
	/** Last pre-turn inject provenance, joined onto Memories rows (T6). */
	memoryLastInject: IKnoxGuiInjectedMemory[];
	memorySessions: IKnoxGuiMemorySession[];
	memoryRecipes: IKnoxGuiMemoryRecipe[];
	memoryRecipesLoading: boolean;
	memoryRecipeError?: string;
	/** Last turn's capture result; set even when the list is empty. */
	memoryRecipeCapture?: IKnoxGuiMemoryRecipeCapture;
	/** Recent capture attempts (newest last), for skip history on the Recipes tab. */
	memoryRecipeCaptures?: IKnoxGuiMemoryRecipeCapture[];
	/** Last matcher decision, including near-misses that were not reused. */
	memoryRecipeLastMatch?: IKnoxGuiMemoryRecipeMatch;
	/** Recipe id whose retire/quarantine/preview/replay request is in flight. */
	memoryRecipeBusyId?: string;
	memoryRecipeQuery: string;
	memoryRecipeFilterStatus: 'all' | IKnoxGuiMemoryRecipe['status'];
	memoryRecipeFilterScope: 'all' | 'project' | 'global';
	memoryRecipeFilterOracle: 'all' | 'build' | 'test' | 'lsp' | 'user';
	memoryRecipeFilterKind: 'all' | 'slots' | 'skill';
	memoryRecipeSortBy: 'recent' | 'uses' | 'score';
	memorySelectedRecipeId?: string;
	memoryRecipePreview?: string;
	memoryRecipePreviewLoading: boolean;
	memorySessionQuery: string;
	memorySelectedSessionId?: string;
	memorySessionHistory?: IKnoxGuiMemorySessionHistory;
	memoryBacklogMatches: IKnoxGuiMemoryBacklogMatch[];
	memoryGraphEntities: IKnoxGuiMemoryGraphEntity[];
	memoryGraphEdges: IKnoxGuiMemoryGraphEdge[];
	memoryGraphQuery: string;
	memoryGraphFilterType: string;
	memoryGraphTotal: number;
	memoryGraphHasMore: boolean;
	memoryGraphStats?: IKnoxGuiMemoryGraphStats;
	memoryExplore?: IKnoxGuiMemoryGraphExplore;
	memoryConfig: Record<string, unknown>;
	reasoningEffortByModel: Record<string, string>;
	checkpointQuery: string;
	checkpointView: KnoxCheckpointPanelTab;
	checkpointThisSession: boolean;
	/** Checkpoint Graph editor: the chat view's session (`useMirroredChatSession`); '' when there is none. */
	checkpointChatSessionId: string;
	checkpointShell?: { state: string; checkpointCount: number };
	checkpointGraphActionBusy: boolean;
	checkpoints: IKnoxGuiCheckpointNode[];
	checkpointBranches: IKnoxGuiCheckpointBranch[];
	selectedCheckpointId?: string;
	checkpointDialog: KnoxCheckpointDialog;
	checkpointRestoreId?: string;
	checkpointRestoreMemory: boolean;
	checkpointRestoreLoading: boolean;
	/** A restore request is in flight; held for 1.5 s after it settles, as in `RestorePreviewDialog`. */
	checkpointRestoring: boolean;
	/** Checkpoint whose restore is in flight; only its response-row button spins (`CheckpointButton.tsx` isRestoring). */
	checkpointRestoringId?: string;
	/** `restorePreviewFailed` / `restoreFailed` i18n keys, or host-provided message text. */
	checkpointRestoreError?: string;
	checkpointRestorePreview?: IKnoxGuiRestorePreview;
	checkpointRestoreSelected: string[];
	/** Restore All deletes extraPaths only when this is checked. Default unchecked. */
	checkpointRestoreDeleteExtras: boolean;
	checkpointRestoreShowDiff: boolean;
	checkpointRestoreDiff?: IKnoxGuiCheckpointDiff;
	checkpointCompareLeftId?: string;
	checkpointCompareRightId?: string;
	checkpointComparePickId?: string;
	checkpointCompareLoading: boolean;
	checkpointCompareError?: string;
	checkpointCompareDiff?: IKnoxGuiCheckpointDiff;
	checkpointDiffView: 'split' | 'unified';
	checkpointDiffWrap: boolean;
	checkpointDiffSelectedFile?: string;
	checkpointConfig?: IKnoxGuiCheckpointConfig;
	checkpointConfigDraft?: IKnoxGuiCheckpointConfig;
	checkpointConfigStatus?: { type: 'success' | 'error' | 'info'; messageKey: string; detail?: string };
	/** `CheckpointConfig.tsx` `isLoading`: load or save in flight. */
	checkpointConfigLoading: boolean;
	checkpointDashboard?: IKnoxGuiCheckpointDashboard;
	checkpointDashboardTab: 'overview' | 'storage' | 'activity' | 'ai';
	checkpointDashboardLoading: boolean;
	checkpointAnalysis?: IKnoxGuiCheckpointAnalysis;
	checkpointAnalysisGroups: IKnoxGuiCheckpointAnalysisGroup[];
	/** `listCheckpoints {limit: 50}` catalog backing the Analysis selector. */
	checkpointAnalysisCatalog: Array<{ id: string; description: string }>;
	checkpointAnalysisCatalogLoading: boolean;
	checkpointAnalysisId?: string;
	checkpointAnalysisPending: boolean;
	checkpointShareBundles: IKnoxGuiCheckpointShareBundle[];
	checkpointShareAudit: IKnoxGuiCheckpointAuditRecord[];
	checkpointShareTab: 'shared' | 'audit';
	checkpointShareLoading: boolean;
	checkpointGraphUi: IKnoxGuiCheckpointGraphUi;
	checkpointHeadId?: string;
	checkpointGraphHasMore: boolean;
	checkpointGraphLimit: number;
	checkpointGraphLoadMoreError?: string;
	/** CP-38: working-tree stash stack length for the graph chip. */
	checkpointStashCount: number;
	/** CP-39: detached checkout pointer shown on the graph. */
	checkpointDetachedFrom?: { checkpointId: string; previousBranchId?: string };
	/** CP-43: in-progress merge / cherry-pick / revert. */
	checkpointMergeInProgress?: {
		operation: 'merge' | 'cherry_pick' | 'revert';
		sourceName?: string;
		targetName?: string;
		conflictPaths: string[];
	};
	/** CP-46: in-progress bisect. */
	checkpointBisectInProgress?: {
		currentId?: string;
		remaining: number;
		firstBadId?: string;
	};
	checkpointWorkingTreePaths: string[];
	checkpointWorkspaceFolders: Array<{ path: string; name: string }>;
	checkpointActiveWorkspace?: string;
	checkpointListTotal: number;
	checkpointListHasMore: boolean;
	checkpointListLoading: boolean;
	checkpointListLoadingMore: boolean;
	checkpointListItems: IKnoxGuiCheckpointNode[];
	/** `listCheckpoints` `compareCatalog`: every listable checkpoint, for compare targets and labels. */
	checkpointCompareCatalog: Array<{ id: string; description: string; created: string }>;
	checkpointTimeline: IKnoxGuiCheckpointNode[];
	checkpointTimelineBranches: IKnoxGuiCheckpointBranch[];
	checkpointTimelineLoading: boolean;
	promptDraft?: IKnoxGuiPromptDraft;
	restoreNotice?: { sessionId: string; content: string };
	setupComplete: boolean;
	fatalConfig: boolean;
	historyHydrateNotice: 'large' | null;
	/** Shared loop: the stream failed transiently and the host is retrying (K-010). Never persisted. */
	/** MC-25: this turn's recipe decision (set by `knox/startTurn`; cleared on the next submit). */
	recipeDecision?: IKnoxGuiRecipeDecision;
	streamRetry?: { attempt: number; maxAttempts: number; usingFallback: boolean };
	/** K-012: last prompt size for the composer meter (per session, never persisted). */
	contextUsage?: IKnoxGuiContextUsage;
	/** K-005: the first-run permission notice was dismissed. Persisted. */
	permissionNoticeDismissed: boolean;
	/** First-run Memory Brain notice. Persisted. */
	memoryNoticeDismissed: boolean;
	/** K-042: messages typed while a turn runs. Written to workspace storage on every change. */
	messageQueue: IKnoxGuiQueuedMessage[];
	autoScroll: boolean;
	startersExpanded: boolean;
	/** `session.symbols`: file uri → symbols from `context/getSymbolsForFiles`. */
	fileSymbols: Record<string, IKnoxGuiSymbol[]>;
}

function emptyRoleModels(): Record<KnoxModelRole, IKnoxGuiModel[]> {
	return { chat: [], edit: [], apply: [], viewRead: [], realTimeSearch: [] };
}

export function createInitialKnoxGuiState(): IKnoxGuiState {
	return {
		route: KnoxGuiRoute.Chat,
		overlay: null,
		language: 'en',
		input: '',
		inputDoc: emptyInputDoc(),
		inputFocused: false,
		sessionId: '',
		sessionTitle: '',
		history: [],
		isStreaming: false,
		isLoadingHistory: false,
		mode: KNOX_GUI_DEFAULT_SESSION_MODE,
		permissionMode: DEFAULT_PERMISSION_MODE,
		planMode: false,
		executePlanTurn: false,
		permissionNoticeDismissed: false,
		memoryNoticeDismissed: false,
		messageQueue: [],
		models: [],
		modelsByRole: emptyRoleModels(),
		selectedModelByRole: {},
		slashCommands: [],
		bookmarkedSlash: [],
		rules: [],
		tools: [],
		toolSettings: {},
		toolGroupExcluded: [],
		sessionToolAllowlist: [],
		contextProviders: [],
		defaultContext: [],
		recentSlash: [],
		showSessionTabs: false,
		settingsTab: 'general',
		fontSize: 14,
		vscColors: {},
		vscTokenColors: {},
		webSearchEnabled: false,
		webSearchSupported: false,
		imagesSupported: false,
		toolsSupported: true,
		thinkingPlaceholder: false,
		reasoningEfforts: [],
		codeWrap: false,
		codeBlockToolbarPosition: 'top',
		showChatScrollbar: false,
		autoNameSessionTitles: true,
		markdownFormatting: true,
		agentProfile: 'default',
		agentMaxSteps: 0,
		agentDoomLoopThreshold: 3,
		agentViewSubdirectoryMaxFiles: 1000,
		jevEnabled: false,
		jevModel: KNOX_GUI_JEV_MODEL_JEV,
		recipeSettings: { enabled: false, autoReplay: 'off', selfImprove: false },
		memoryBrainSettings: { enabled: true, workspaceEnabled: true },
		policy: { paths: '', commands: '', externalDirectory: 'ask', sandboxDestructive: true },
		configError: [],
		historySessions: [],
		historyQuery: '',
		pinnedSessionIds: [],
		historyContentHits: {},
		historySelected: [],
		historySelectionMode: false,
		historyConfirmDelete: false,
		promptPath: '',
		pendingFiles: [],
		tabs: [],
		activeTabId: '',
		worktree: { enabled: false, busy: false, files: [] },
		review: { enabled: false, busy: false, files: [] },
		hooks: { open: false, events: [], entries: [] },
		backgroundJobs: [],
		jobsPanelOpen: true,
		orgTab: 'board',
		orgLoading: false,
		orgDetailLoading: false,
		orgActionBusy: false,
		orgConfigLoading: false,
		departmentMode: false,
		taskPlan: [],
		injectedMemories: [],
		memoryMode: 'summarized',
		gitDiffFiles: [],
		find: { open: false, query: '', caseSensitive: false, regex: false, current: 0, total: 0, matchIndexes: [] },
		mentionOpen: false,
		slashOpen: false,
		suggestItems: [],
		suggestQuery: '',
		suggestSelected: 0,
		suggestLoading: false,
		suggestCodeToEdit: false,
		contextItems: [],
		codeToEdit: [],
		editStatus: 'not-started',
		editPreviousInputs: [],
		images: [],
		historicalImages: [],
		isGatheringContext: false,
		addFileOpen: false,
		applyStates: [],
		agentMeterOpen: false,
		toolLoopSteps: 0,
		oauthConnected: false,
		openrouterOauthConnected: false,
		addModelModalProvider: 'knoxchat',
		addModelDraft: {},
		addModelBulk: false,
		knoxChatModels: [],
		knoxChatModelsLoading: false,
		openrouterModels: [],
		openrouterModelsLoading: false,
		batchApplying: false,
		memoryTab: 'overview',
		memoryTabHydrated: false,
		memoryQuery: '',
		memoryFilterCategory: 'all',
		memoryFilterTier: 'all',
		memoryFilterPinned: 'all',
		memorySortBy: 'recent',
		memoryHasMore: false,
		memoryBusy: false,
		memoryOverviewLoading: false,
		memoryConsolidating: false,
		memoriesLoading: false,
		memoriesLoadingMore: false,
		memoryBrowserBusy: false,
		memorySessionsLoading: false,
		memorySessionHistoryLoading: false,
		memoryBacklogSearching: false,
		memoryGraphLoading: false,
		memoryGraphLoadingMore: false,
		memoryConfigLoading: false,
		checkpointConfigLoading: false,
		memoryReviewDue: [],
		memories: [],
		memoryLastInject: [],
		memorySessions: [],
		memoryRecipes: [],
		memoryRecipesLoading: false,
		memoryRecipeQuery: '',
		memoryRecipeFilterStatus: 'all',
		memoryRecipeFilterScope: 'all',
		memoryRecipeFilterOracle: 'all',
		memoryRecipeFilterKind: 'all',
		memoryRecipeSortBy: 'recent',
		memoryRecipePreviewLoading: false,
		memorySessionQuery: '',
		memoryBacklogMatches: [],
		memoryGraphEntities: [],
		memoryGraphEdges: [],
		memoryGraphQuery: '',
		memoryGraphFilterType: 'all',
		memoryGraphTotal: 0,
		memoryGraphHasMore: false,
		memoryConfig: {},
		reasoningEffortByModel: {},
		checkpointQuery: '',
		checkpointView: 'graph',
		checkpointThisSession: true,
		checkpointChatSessionId: '',
		checkpoints: [],
		checkpointBranches: [],
		checkpointDialog: null,
		checkpointGraphActionBusy: false,
		checkpointRestoreMemory: false,
		checkpointRestoreLoading: false,
		checkpointRestoring: false,
		checkpointRestoreSelected: [],
		checkpointRestoreDeleteExtras: false,
		checkpointRestoreShowDiff: false,
		checkpointCompareLoading: false,
		checkpointDiffView: 'split',
		checkpointDiffWrap: true,
		checkpointDashboardTab: 'overview',
		checkpointDashboardLoading: false,
		checkpointAnalysisGroups: [],
		checkpointAnalysisCatalog: [],
		checkpointAnalysisCatalogLoading: false,
		checkpointAnalysisPending: false,
		checkpointShareBundles: [],
		checkpointShareAudit: [],
		checkpointShareTab: 'shared',
		checkpointShareLoading: false,
		checkpointGraphUi: {
			hiddenColumns: [],
			columnWidths: { date: 152, kind: 104, id: 112 },
			mute: true,
			detailsLocation: 'inline',
			dateStyle: 'relative',
			laneColors: ['#61afef', '#98c379', '#e5c07b', '#e06c75', '#c678dd', '#56b6c2', '#d19a66', '#abb2bf'],
			fileView: 'list',
		},
		checkpointGraphHasMore: false,
		checkpointGraphLimit: 100,
		checkpointStashCount: 0,
		checkpointDetachedFrom: undefined,
		checkpointWorkingTreePaths: [],
		checkpointWorkspaceFolders: [],
		checkpointListTotal: 0,
		checkpointListHasMore: false,
		checkpointListLoading: false,
		checkpointListLoadingMore: false,
		checkpointListItems: [],
		checkpointCompareCatalog: [],
		checkpointTimeline: [],
		checkpointTimelineBranches: [],
		checkpointTimelineLoading: false,
		setupComplete: false,
		fatalConfig: false,
		historyHydrateNotice: null,
		autoScroll: true,
		startersExpanded: false,
		fileSymbols: {},
	};
}

const PLACEHOLDER_SESSION_TAB_TITLE = /^(?:Chat|\u5bf9\u8bdd)\s+\d+$/i;
const NEW_CHAT_TAB_TITLES = new Set(['New Chat', '\u65b0\u5efa\u5bf9\u8bdd']);

/** Untitled leftover tabs (`Chat 12`, `New Chat`) — not a real conversation title. */
export function knoxGuiIsPlaceholderSessionTabTitle(title: string): boolean {
	const trimmed = title.trim();
	return !trimmed || PLACEHOLDER_SESSION_TAB_TITLE.test(trimmed) || NEW_CHAT_TAB_TITLES.has(trimmed);
}

export function knoxGuiPruneSessionTabs(
	tabs: readonly IKnoxGuiSessionTab[],
	opts: { activeTabId: string; currentSessionId?: string; savedSessionIds?: ReadonlySet<string> },
): { tabs: IKnoxGuiSessionTab[]; activeTabId: string } {
	const next = tabs.filter(tab => {
		if (tab.id === opts.activeTabId) {
			return true;
		}
		if (opts.currentSessionId && tab.sessionId === opts.currentSessionId) {
			return true;
		}
		if (tab.sessionId && opts.savedSessionIds?.has(tab.sessionId)) {
			return true;
		}
		return !knoxGuiIsPlaceholderSessionTabTitle(tab.title);
	});
	return {
		tabs: next,
		activeTabId: next.some(tab => tab.id === opts.activeTabId) ? opts.activeTabId : (next[0]?.id ?? ''),
	};
}

export function knoxGuiPruneSessionTabsFromState(state: {
	tabs: readonly IKnoxGuiSessionTab[];
	activeTabId: string;
	sessionId?: string;
	historySessions?: ReadonlyArray<{ id: string }>;
}): { tabs: IKnoxGuiSessionTab[]; activeTabId: string } {
	return knoxGuiPruneSessionTabs(state.tabs, {
		activeTabId: state.activeTabId,
		currentSessionId: state.sessionId,
		savedSessionIds: new Set((state.historySessions ?? []).map(session => session.id)),
	});
}

export function knoxGuiVisibleSessionTabs(state: {
	tabs: readonly IKnoxGuiSessionTab[];
	activeTabId?: string;
	sessionId?: string;
	historySessions?: ReadonlyArray<{ id: string }>;
}): IKnoxGuiSessionTab[] {
	return knoxGuiPruneSessionTabsFromState({
		tabs: state.tabs,
		activeTabId: state.activeTabId ?? '',
		sessionId: state.sessionId,
		historySessions: state.historySessions,
	}).tabs;
}

function assignSessionTab(
	tabs: IKnoxGuiSessionTab[],
	tabId: string,
	sessionId: string,
	title: string,
): { tabs: IKnoxGuiSessionTab[]; activeTabId: string } {
	return {
		tabs: tabs.map(tab => tab.id === tabId ? { ...tab, sessionId, title: title || tab.title } : tab),
		activeTabId: tabId,
	};
}

export function applySessionTabChange(
	tabs: IKnoxGuiSessionTab[],
	activeTabId: string,
	currentSessionId: string,
	currentSessionTitle: string,
	newTabId: string,
): { tabs: IKnoxGuiSessionTab[]; activeTabId: string } {
	if (!currentSessionId) {
		return { tabs, activeTabId };
	}
	const activeTab = tabs.find(tab => tab.id === activeTabId) ?? tabs.find(tab => !tab.sessionId) ?? tabs[tabs.length - 1];
	if (!activeTab) {
		const tab = { id: newTabId, title: currentSessionTitle || 'Chat 1', sessionId: currentSessionId };
		return { tabs: [tab], activeTabId: tab.id };
	}
	if (activeTab.sessionId === currentSessionId) {
		return {
			tabs: tabs.map(tab => tab.id === activeTab.id ? { ...tab, title: currentSessionTitle || tab.title } : tab),
			activeTabId: activeTab.id,
		};
	}
	const existing = tabs.find(tab => tab.sessionId === currentSessionId);
	if (existing) {
		return {
			tabs: tabs
				.filter(tab => tab.sessionId || tab.id === existing.id)
				.map(tab => ({
					...tab,
					title: tab.sessionId === currentSessionId ? (currentSessionTitle || tab.title) : tab.title,
				})),
			activeTabId: existing.id,
		};
	}
	if (!activeTab.sessionId) {
		return assignSessionTab(tabs, activeTab.id, currentSessionId, currentSessionTitle);
	}
	if (knoxGuiIsPlaceholderSessionTabTitle(currentSessionTitle)) {
		const vacant = tabs.find(tab => !tab.sessionId || knoxGuiIsPlaceholderSessionTabTitle(tab.title));
		if (vacant) {
			return assignSessionTab(tabs, vacant.id, currentSessionId, currentSessionTitle);
		}
	}
	if (knoxGuiIsPlaceholderSessionTabTitle(activeTab.title)) {
		return assignSessionTab(tabs, activeTab.id, currentSessionId, currentSessionTitle);
	}
	const tab = { id: newTabId, title: currentSessionTitle || 'Chat', sessionId: currentSessionId };
	return { tabs: [...tabs, tab], activeTabId: tab.id };
}

export function applyCloseTab(
	tabs: IKnoxGuiSessionTab[],
	activeTabId: string,
	closeId: string,
): { tabs: IKnoxGuiSessionTab[]; activeTabId: string; loadSessionId?: string; startNew: boolean } {
	const closingActive = (tabs.find(tab => tab.id === closeId)?.id ?? '') === activeTabId || closeId === activeTabId;
	const next = tabs.filter(tab => tab.id !== closeId);
	if (!closingActive) {
		return { tabs: next, activeTabId, startNew: false };
	}
	if (!next.length) {
		return { tabs: [], activeTabId: '', startNew: true };
	}
	const last = next[next.length - 1];
	return { tabs: next, activeTabId: last.id, loadSessionId: last.sessionId, startNew: !last.sessionId };
}

export function applyNavigateTo(state: IKnoxGuiState, path: string, toggle?: boolean): IKnoxGuiState {
	const overlay = lumpOverlaySectionForPath(path);
	if (overlay) {
		const nextOverlay = toggle && state.overlay === overlay ? null : overlay;
		return { ...state, route: KnoxGuiRoute.Chat, overlay: nextOverlay };
	}
	if (toggle && knoxGuiRouteFromPath(path) === state.route && path !== '/') {
		return { ...state, route: KnoxGuiRoute.Chat, overlay: null };
	}
	const route = knoxGuiRouteFromPath(path);
	const providerName = path.startsWith('/addModel/provider/')
		? path.slice('/addModel/provider/'.length)
		: undefined;
	return { ...state, route, overlay: null, providerName };
}
