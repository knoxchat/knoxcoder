/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { CancellationTokenSource } from '../../../../base/common/cancellation.js';
import { Disposable } from '../../../../base/common/lifecycle.js';
import { language as platformLanguage } from '../../../../base/common/platform.js';
import { ICommandService } from '../../../../platform/commands/common/commands.js';
import { IStorageService, StorageScope, StorageTarget } from '../../../../platform/storage/common/storage.js';
import { knoxGuiResolveLanguage } from '../common/knoxGuiPersist.js';
import { createStreamUpdateCoalescer } from '../common/knoxGuiChat.js';
import { createLatestValueCoalescer } from '../common/knoxGuiTools.js';
import { IKnoxGuiMessage, KnoxGuiOverlay, KnoxGuiRoute } from '../common/knoxGuiProtocol.js';
import { IKnoxGuiContextItem, IKnoxGuiFindState, IKnoxGuiGitDiffFile, IKnoxGuiHistoryItem, IKnoxGuiModel, IKnoxGuiState, IKnoxGuiSuggestItem, IKnoxGuiToolCall, KnoxChatMode, KnoxCheckpointPanelTab, KnoxGuiLanguage, KnoxModelRole, KnoxPermissionMode } from '../common/knoxGuiState.js';
import { type IKnoxGuiAddModelPackage } from '../common/knoxGuiOverlays.js';
import { fileHitToSuggestItem, inputDocFromPlainText, type IKnoxGuiComposerInputHistory, type IKnoxGuiDocCaret, type IKnoxGuiInputBlock } from '../common/knoxGuiInput.js';
import { DEFAULT_CHECKPOINT_CONFIG } from '../common/knoxGuiCheckpoints.js';
import { KnoxGuiMessenger } from './knoxGuiMessenger.js';
import { KnoxGuiStore } from './knoxGuiStore.js';
import { LANGUAGE_KEY } from './gui/controller/helpers.js';
import { KNOX_PINNED_SESSIONS_KEY, knoxGuiParsePinned } from '../common/knoxGuiSessions.js';
import * as knoxGuiConfig from './gui/controller/config.js';
import * as knoxGuiInbound from './gui/controller/inbound.js';
import * as knoxGuiSessions from './gui/controller/sessions.js';
import * as knoxGuiModels from './gui/controller/models.js';
import * as knoxGuiComposer from './gui/controller/composer.js';
import * as knoxGuiStream from './gui/controller/stream.js';
import * as knoxGuiTools from './gui/controller/tools.js';
import * as knoxGuiSharedTurn from './gui/controller/sharedTurn.js';
import * as knoxGuiPanels from './gui/controller/panels.js';
import * as knoxGuiMemory from './gui/controller/memory.js';
import * as knoxGuiOrg from './gui/controller/org.js';
import type { KnoxOrgCeoAction, KnoxOrgTabId } from '../common/knoxGuiOrg.js';
import * as knoxGuiOrgSettings from './gui/controller/orgSettings.js';
import type { IKnoxOrgHostSettings, KnoxOrgConfigOp } from '../common/knoxGuiOrgSettings.js';
import * as knoxGuiCheckpoints from './gui/controller/checkpoints.js';
import * as knoxGuiRecipe from './gui/controller/recipe.js';
import * as knoxGuiPersistence from './gui/controller/persistence.js';

export class KnoxGuiController extends Disposable {
	streamCancel: CancellationTokenSource | undefined;
	/** Set by Stop; no further rounds or tool continuations until the next submit. */
	turnAborted = false;
	/** True from submit() start until its `finally`; outlives a dropped `isStreaming` flag. */
	turnActive = false;
	/** Memory / restore inject built at submit, reused by every round of the turn. */
	turnInject: { sessionId: string; content: string } | undefined;
	/** Alt-submit / noContext: skip Turn Context (open files / git / diagnostics). */
	turnNoContext = false;
	/** K-066: Execute seeds doom-loop from the Plan-mode explore tools. */
	seedSessionDoom = false;
	/** Verified-recipe worked example from `knox/startTurn` (MC-24); merged into `turnInject` at submit. */
	turnRecipeHint: string | undefined;
	/** Resolves the recipe preview card (MC-35); set only while it waits for the user. */
	recipeChoice: ((choice: 'apply' | 'skip') => void) | undefined;
	/** Shared-loop turn being rendered ; unset when no shared turn runs. */
	sharedTurn: knoxGuiSharedTurn.IKnoxGuiSharedTurn | undefined;
	/** Orders `knox/chatTurnEvent` handling. */
	sharedTurnQueue: Promise<void> = Promise.resolve();
	/** First workspace folder URI (`window.workspacePaths[0]` in the reference); '' without a folder. */
	workspaceDirectory = '';
	/** This folder already has a saved permission mode; heuristic must not overwrite. */
	workspacePermissionSaved = false;
	/** Core sessionPermission applied this window; config reloads must not re-flip. */
	sessionPermissionApplied = false;
	mentionLiveTimer: ReturnType<typeof setTimeout> | undefined;
	/** Caret of the last composer input; triggers and chips are resolved there instead of at the end. */
	composerCaret: IKnoxGuiDocCaret | undefined;
	/** Where the widget should put the caret after the next repaint of the composer. */
	pendingComposerCaret: IKnoxGuiDocCaret | undefined;
	/** History item whose message editor owns the open `@` / `/` picker; unset means the main composer. */
	suggestTarget: string | undefined;
	/** Draft access for history message editors, provided by the widget. */
	historyComposer: { doc(id: string): IKnoxGuiInputBlock[]; set(id: string, doc: IKnoxGuiInputBlock[], caret: IKnoxGuiDocCaret): void } | undefined;
	/** Bumped on every picker fetch and on close; older responses are dropped. */
	mentionRequestSeq = 0;
	openFilesTimer: ReturnType<typeof setInterval> | undefined;
	openFileUris: string[] = [];
	openFileItems: IKnoxGuiSuggestItem[] = [];
	readonly submenuItems = new Map<string, IKnoxGuiSuggestItem[]>();
	submenuIndexing = false;
	pendingFilesTimer: ReturnType<typeof setTimeout> | undefined;
	gitPollTimer: ReturnType<typeof setInterval> | undefined;
	heartbeatTimer: ReturnType<typeof setInterval> | undefined;
	heartbeatCleanup: (() => void) | undefined;
	lastGitFetch = 0;
	wasStreaming = false;
	lastRoute: KnoxGuiRoute | undefined;
	lastProviderName: string | undefined;
	lastHistoryOpen = false;
	checkpointGraphUiLoaded = false;
	checkpointLoadSeq = 0;
	checkpointAnalysisSeq = 0;
	memoryGraphSeq = 0;
	/** `config/listProfiles` result; null until the list has loaded. */
	availableProfiles: Record<string, unknown>[] | null = null;
	readonly partialOutputCoalescer = createLatestValueCoalescer<string, unknown>((id, value) => this.applyPartialToolOutput(id, value));
	readonly streamCoalescer = createStreamUpdateCoalescer<{ content: string; toolCalls: IKnoxGuiToolCall[]; thinking?: string; thinkingMeta?: knoxGuiStream.IKnoxGuiThinkingMeta }>(
		value => knoxGuiStream.applyLiveStreamUpdate(this, value),
		{ flushNow: value => value.toolCalls.length > 0 },
	);

	constructor(
		readonly store: KnoxGuiStore,
		readonly messenger: KnoxGuiMessenger,
		@IStorageService readonly storageService: IStorageService,
		@ICommandService readonly commandService: ICommandService,
	) {
		super();
		const storedLanguage = this.storageService.get(LANGUAGE_KEY, StorageScope.PROFILE);
		const language = knoxGuiResolveLanguage(storedLanguage, platformLanguage);
		this.store.setLanguage(language);
		if (storedLanguage !== language) {
			this.storageService.store(LANGUAGE_KEY, language, StorageScope.PROFILE, StorageTarget.USER);
		}
		// The sidebar chat, History, Memory, Checkpoint Graph and Settings each own a controller; they share the
		// stored choice so switching it in any one of them re-renders the others
		// (the original panels follow `guiLanguageChanged` the same way).
		this._register(this.storageService.onDidChangeValue(StorageScope.PROFILE, LANGUAGE_KEY, this._store)(() => {
			const next = this.storageService.get(LANGUAGE_KEY, StorageScope.PROFILE);
			if ((next === 'en' || next === 'zh') && next !== this.store.state.language) {
				this.store.setLanguage(next);
			}
		}));
		this._register(this.storageService.onDidChangeValue(StorageScope.PROFILE, KNOX_PINNED_SESSIONS_KEY, this._store)(() => {
			const pinnedSessionIds = knoxGuiParsePinned(this.storageService.get(KNOX_PINNED_SESSIONS_KEY, StorageScope.PROFILE));
			if (pinnedSessionIds.join('\0') !== this.store.state.pinnedSessionIds.join('\0')) {
				this.store.patch({ pinnedSessionIds });
			}
		}));
		knoxGuiPersistence.restorePersistedState(this);
		this._register(knoxGuiPersistence.installPersistence(this));
		this._register(this.storageService.onDidChangeValue(StorageScope.PROFILE, knoxGuiPersistence.UI_STATE_KEY, this._store)(() => {
			knoxGuiPersistence.applyPersistedToolPermissions(this);
			knoxGuiPersistence.applyPersistedAddModelProvider(this);
			knoxGuiPersistence.applyPersistedSettingsTab(this);
			knoxGuiPersistence.applyPersistedAddModelIntent(this);
		}));
		this._register(this.storageService.onDidChangeValue(StorageScope.PROFILE, knoxGuiPersistence.PROFILE_PREFERENCES_KEY, this._store)(() => {
			knoxGuiPersistence.applyPersistedProfilePreferences(this);
		}));
		this.messenger.subscribeHost(message => this.onHostMessage(message));
		this._register(store.onDidChange(state => this.onRouteChanged(state)));
		let findStreaming = store.state.isStreaming;
		this._register(store.onDidChange(state => {
			if (state.isStreaming !== findStreaming) {
				findStreaming = state.isStreaming;
				if (state.find.open) {
					this.updateFind({});
				}
			}
		}));
		this._register({ dispose: () => this.partialOutputCoalescer.dispose() });
		this._register({ dispose: () => this.streamCoalescer.dispose() });
		this._register({ dispose: () => clearInterval(this.openFilesTimer) });
		this._register({ dispose: () => this.clearGitPoll() });
		this._register({ dispose: () => this.clearHeartbeat() });
		this._register({
			dispose: () => {
				if (this.pendingFilesTimer) {
					clearTimeout(this.pendingFilesTimer);
				}
			}
		});
		void this.setup();
	}

	async setup(): Promise<void> {
		return knoxGuiConfig.setup(this);
	}

	applyConfig(payload: Record<string, unknown> | undefined): void {
		return knoxGuiConfig.applyConfig(this, payload);
	}

	applyProfiles(payload: Record<string, unknown> | undefined): void {
		return knoxGuiConfig.applyProfiles(this, payload);
	}

	onHostMessage(message: IKnoxGuiMessage): void {
		return knoxGuiInbound.onHostMessage(this, message);
	}

	async handleInbound(type: string, data: unknown, messageId: string): Promise<void> {
		return knoxGuiInbound.handleInbound(this, type, data, messageId);
	}

	onRouteChanged(state: IKnoxGuiState): void {
		return knoxGuiInbound.onRouteChanged(this, state);
	}

	async onNavigated(path: string): Promise<void> {
		return knoxGuiInbound.onNavigated(this, path);
	}

	async newSession(options?: { generateTitle?: boolean; saveCurrent?: boolean }): Promise<void> {
		return knoxGuiSessions.newSession(this, options);
	}

	async loadSession(id: string, options?: { saveCurrent?: boolean }): Promise<void> {
		return knoxGuiSessions.loadSession(this, id, options);
	}

	async openHistorySession(sessionId: string): Promise<void> {
		return knoxGuiSessions.openHistorySession(this, sessionId);
	}

	ensureSessionId(): string {
		return knoxGuiSessions.ensureSessionId(this);
	}

	async activateTab(tabId: string): Promise<void> {
		return knoxGuiSessions.activateTab(this, tabId);
	}

	async closeTab(tabId: string): Promise<void> {
		return knoxGuiSessions.closeTab(this, tabId);
	}

	async deleteSessions(ids: string[]): Promise<void> {
		return knoxGuiSessions.deleteSessions(this, ids);
	}

	syncActiveSession(): void {
		return knoxGuiSessions.syncActiveSession(this);
	}

	sessionTitleFallback(): string {
		return knoxGuiSessions.sessionTitleFallback(this);
	}

	async saveCurrentSession(options?: { generateTitle?: boolean }): Promise<void> {
		return knoxGuiSessions.saveCurrentSession(this, options);
	}

	historyFromRaw(item: Record<string, unknown>, index: number): IKnoxGuiHistoryItem {
		return knoxGuiSessions.historyFromRaw(this, item, index);
	}

	async setLanguage(language: KnoxGuiLanguage): Promise<void> {
		return knoxGuiConfig.setLanguage(this, language);
	}

	async updateSharedConfig(sharedConfig: Record<string, unknown>): Promise<void> {
		return knoxGuiConfig.updateSharedConfig(this, sharedConfig);
	}

	setMode(mode: KnoxChatMode): void {
		return knoxGuiModels.setMode(this, mode);
	}

	async exitEditMode(nextMode?: KnoxChatMode, options?: { restoreLastSession?: boolean }): Promise<void> {
		return knoxGuiSessions.exitEditMode(this, nextMode, options);
	}

	enterEditMode(options: { clearSession: boolean; deferFocusMs?: number }): void {
		return knoxGuiSessions.enterEditMode(this, options);
	}

	focusHostEditor(): void {
		return knoxGuiSessions.focusHostEditor(this);
	}

	selectModel(role: KnoxModelRole, title: string | null): void {
		return knoxGuiModels.selectModel(this, role, title);
	}

	cycleChatModel(direction: 1 | -1): void {
		return knoxGuiModels.cycleChatModel(this, direction);
	}

	deleteModel(title: string): void {
		return knoxGuiModels.deleteModel(this, title);
	}

	chatModels(): IKnoxGuiModel[] {
		return knoxGuiModels.chatModels(this);
	}

	setReasoningEffort(effort: string): void {
		return knoxGuiModels.setReasoningEffort(this, effort);
	}

	setOverlay(overlay: KnoxGuiOverlay): void {
		return knoxGuiModels.setOverlay(this, overlay);
	}

	setSettingsTab(tab: string): void {
		return knoxGuiModels.setSettingsTab(this, tab);
	}

	async resolveWorkspaceDirectory(): Promise<string> {
		return knoxGuiSessions.resolveWorkspaceDirectory(this);
	}

	async refreshHistorySessions(): Promise<void> {
		return knoxGuiSessions.refreshHistorySessions(this);
	}

	async refreshHistoryOnShow(): Promise<void> {
		return knoxGuiSessions.refreshHistoryOnShow(this);
	}

	applyAgentProfile(value: string): void {
		return knoxGuiConfig.applyAgentProfile(this, value);
	}

	savePrompt(draft: { name: string; description: string; prompt: string }): void {
		return knoxGuiComposer.savePrompt(this, draft);
	}

	insertContextProvider(title: string): void {
		return knoxGuiComposer.insertContextProvider(this, title);
	}

	cycleToolPermission(name: string): void {
		return knoxGuiTools.cycleToolPermission(this, name);
	}

	async renameSession(id: string, title: string): Promise<void> {
		return knoxGuiSessions.renameSession(this, id, title);
	}

	togglePinnedSession(id: string): void {
		return knoxGuiSessions.togglePinnedSession(this, id);
	}

	searchHistoryContent(query: string): void {
		return knoxGuiSessions.searchHistoryContent(this, query);
	}

	async forkSession(index: number): Promise<void> {
		return knoxGuiSessions.forkSession(this, index);
	}

	async exportSession(id: string): Promise<void> {
		return knoxGuiSessions.exportSession(this, id);
	}

	toggleBookmark(name: string): void {
		return knoxGuiComposer.toggleBookmark(this, name);
	}

	cycleToolSetting(name: string): void {
		return knoxGuiTools.cycleToolSetting(this, name);
	}

	applyToolPreset(preset: 'safe' | 'yolo'): void {
		return knoxGuiTools.applyToolPreset(this, preset);
	}

	toggleToolGroup(group: string): void {
		return knoxGuiTools.toggleToolGroup(this, group);
	}

	updateFind(partial: Partial<IKnoxGuiFindState>): void {
		return knoxGuiComposer.updateFind(this, partial);
	}

	openFind(): void {
		return knoxGuiComposer.openFind(this);
	}

	closeFind(): void {
		return knoxGuiComposer.closeFind(this);
	}

	stepFind(delta: number): void {
		return knoxGuiComposer.stepFind(this, delta);
	}

	async submit(starterPrompt?: string, modifiers?: { noContext?: boolean; altKey?: boolean; index?: number; doc?: ReturnType<typeof inputDocFromPlainText>; images?: string[] }): Promise<void> {
		return knoxGuiStream.submit(this, starterPrompt, modifiers);
	}

	cancel(): void {
		return knoxGuiStream.cancel(this);
	}

	removeQueuedMessage(id: string): void {
		return knoxGuiStream.removeQueuedMessage(this, id);
	}

	async sendQueuedMessageNow(id: string): Promise<void> {
		return knoxGuiStream.sendQueuedMessageNow(this, id);
	}

	cancelTool(id: string): void {
		return knoxGuiTools.cancelTool(this, id);
	}

	async approveTool(id: string, always?: boolean): Promise<void> {
		return knoxGuiStream.approveTool(this, id, always);
	}

	denyTool(id: string): void {
		return knoxGuiTools.denyTool(this, id);
	}

	answerAskUser(id: string, answers: Record<string, string>): void {
		return knoxGuiTools.answerAskUser(this, id, answers);
	}

	evaluateToolDecision(call: IKnoxGuiToolCall): ReturnType<typeof knoxGuiTools.evaluateToolDecision> {
		return knoxGuiTools.evaluateToolDecision(this, call);
	}

	async resolveTools(toolCalls: IKnoxGuiToolCall[]): Promise<void> {
		return knoxGuiTools.resolveTools(this, toolCalls);
	}

	async syncPendingTools(): Promise<void> {
		return knoxGuiTools.syncPendingTools(this);
	}

	async continueAfterTool(): Promise<void> {
		return knoxGuiStream.continueAfterTool(this);
	}

	enqueueChatTurnEvent(data: unknown): void {
		return knoxGuiSharedTurn.enqueueChatTurnEvent(this, data);
	}

	async maybeContinueTurn(): Promise<void> {
		return knoxGuiStream.maybeContinueTurn(this);
	}

	mergeToolCalls(toolCalls: IKnoxGuiToolCall[], raw: unknown[]): void {
		return knoxGuiTools.mergeToolCalls(this, toolCalls, raw);
	}

	finalizeGeneratingTools(toolCalls: IKnoxGuiToolCall[]): void {
		return knoxGuiTools.finalizeGeneratingTools(this, toolCalls);
	}

	applyPartialToolOutput(id: string, value: unknown): void {
		return knoxGuiTools.applyPartialToolOutput(this, id, value);
	}

	cancelInFlightTools(): void {
		return knoxGuiTools.cancelInFlightTools(this);
	}

	async gatherContext(doc: ReturnType<typeof inputDocFromPlainText>, fullInput: string, noContext: boolean): Promise<{ items: NonNullable<IKnoxGuiHistoryItem['contextItems']> }> {
		return knoxGuiStream.gatherContext(this, doc, fullInput, noContext);
	}

	findTool(id: string): IKnoxGuiToolCall | undefined {
		return knoxGuiTools.findTool(this, id);
	}

	patchTool(id: string, patch: Partial<IKnoxGuiToolCall>): void {
		return knoxGuiTools.patchTool(this, id, patch);
	}

	patchLastThinking(thinking: string, meta?: knoxGuiStream.IKnoxGuiThinkingMeta): void {
		return knoxGuiStream.patchLastThinking(this, thinking, meta);
	}

	finishThinking(): void {
		return knoxGuiStream.finishThinking(this);
	}

	patchHistoryItem(id: string, patch: Partial<IKnoxGuiHistoryItem>): void {
		return knoxGuiStream.patchHistoryItem(this, id, patch);
	}

	async ensureCheckpointForLastAssistant(): Promise<void> {
		return knoxGuiCheckpoints.ensureCheckpointForLastAssistant(this);
	}

	async ensureCheckpoint(item: IKnoxGuiHistoryItem, index: number): Promise<string | undefined> {
		return knoxGuiCheckpoints.ensureCheckpoint(this, item, index);
	}

	/** MC-35: Apply / Skip on the recipe preview card. */
	answerRecipeChoice(choice: 'apply' | 'skip'): void {
		knoxGuiRecipe.answerRecipeChoice(this, choice);
	}

	setRecipeSlotValue(name: string, value: string): void {
		knoxGuiRecipe.setRecipeSlotValue(this, name, value);
	}

	flushRecipeSlotInputs(root: ParentNode): void {
		knoxGuiRecipe.flushRecipeSlotInputs(this, root);
	}

	/** T5: Recipes tab Preview — ask card, nothing written. */
	previewMemoryRecipe(recipeId: string): void {
		void knoxGuiRecipe.previewMemoryRecipe(this, recipeId);
	}

	/** T5: Recipes tab Replay — ask card, or apply if this recipe is already previewed. */
	replayMemoryRecipe(recipeId: string): void {
		void knoxGuiRecipe.replayMemoryRecipe(this, recipeId);
	}

	async loadRecipeSettings(): Promise<void> {
		return knoxGuiRecipe.loadRecipeSettings(this);
	}

	async setRecipeSettings(patch: Partial<IKnoxGuiState['recipeSettings']>): Promise<void> {
		return knoxGuiRecipe.setRecipeSettings(this, patch);
	}

	/** MC-42 / T13: "Promote to skill" from the chat notice or the Recipes tab. */
	promoteRecipeSkill(scope: 'project' | 'global', recipeId?: string): void {
		void knoxGuiRecipe.promoteRecipeSkill(this, scope, recipeId);
	}

	restoreCheckpoint(checkpointId: string, rewindMemory = false): void {
		return knoxGuiCheckpoints.restoreCheckpoint(this, checkpointId, rewindMemory);
	}

	deleteMessage(index: number): void {
		return knoxGuiStream.deleteMessage(this, index);
	}

	continueGeneration(): void {
		return knoxGuiStream.continueGeneration(this);
	}

	clearStreamError(): void {
		return knoxGuiStream.clearStreamError(this);
	}

	acceptAllApplies(): void {
		return knoxGuiStream.acceptAllApplies(this);
	}

	rejectAllApplies(): void {
		return knoxGuiStream.rejectAllApplies(this);
	}

	copyText(text: string): void {
		return knoxGuiStream.copyText(this, text);
	}

	async loadMentions(query: string): Promise<void> {
		return knoxGuiComposer.loadMentions(this, query);
	}

	async loadSlash(query: string): Promise<void> {
		return knoxGuiComposer.loadSlash(this, query);
	}

	insertSuggest(item: IKnoxGuiSuggestItem): void {
		return knoxGuiComposer.insertSuggest(this, item);
	}

	applySuggest(item: IKnoxGuiSuggestItem): void {
		return knoxGuiComposer.applySuggest(this, item);
	}

	closeSuggest(): void {
		return knoxGuiComposer.closeSuggest(this);
	}

	exitSuggestSubmenu(): void {
		return knoxGuiComposer.exitSuggestSubmenu(this);
	}

	onComposerInput(caret?: IKnoxGuiDocCaret, target?: string): void {
		return knoxGuiComposer.onComposerInput(this, caret, target);
	}

	submitQueryProvider(value: string): void {
		return knoxGuiComposer.submitQueryProvider(this, value);
	}

	cancelQueryProvider(): void {
		return knoxGuiComposer.cancelQueryProvider(this);
	}

	async refreshOpenFiles(): Promise<void> {
		return knoxGuiComposer.refreshOpenFiles(this);
	}

	async addAllOpenFilesToEdit(): Promise<void> {
		return knoxGuiComposer.addAllOpenFilesToEdit(this);
	}

	openCodeToEdit(code: IKnoxGuiState['codeToEdit'][number]): void {
		return knoxGuiComposer.openCodeToEdit(this, code);
	}

	beginEditUser(index: number): void {
		return knoxGuiComposer.beginEditUser(this, index);
	}

	cancelEditUser(): void {
		return knoxGuiComposer.cancelEditUser(this);
	}

	async submitEditedUser(index: number, doc: ReturnType<typeof inputDocFromPlainText>, images?: string[], altKey?: boolean): Promise<void> {
		return knoxGuiComposer.submitEditedUser(this, index, doc, images, altKey);
	}

	removeHistoricalImage(index: number): void {
		return knoxGuiComposer.removeHistoricalImage(this, index);
	}

	removeImage(index: number): void {
		return knoxGuiComposer.removeImage(this, index);
	}

	removeContextItem(index: number): void {
		return knoxGuiComposer.removeContextItem(this, index);
	}

	removeCodeToEdit(index: number): void {
		return knoxGuiComposer.removeCodeToEdit(this, index);
	}

	mentionDroppedFile(uri: string): void {
		return knoxGuiComposer.mentionDroppedFile(this, uri);
	}

	async searchAddFiles(query: string): Promise<IKnoxGuiSuggestItem[]> {
		return knoxGuiComposer.searchAddFiles(this, query);
	}

	async addFilesToEdit(uris: string[]): Promise<void> {
		return knoxGuiComposer.addFilesToEdit(this, uris);
	}

	showFile(filepath: string, options?: { startLine?: number; endLine?: number }): void {
		return knoxGuiPanels.showFile(this, filepath, options);
	}

	openContextItem(ctx: IKnoxGuiContextItem): void {
		knoxGuiPanels.openContextItem(this, ctx);
	}

	openGitFile(file: IKnoxGuiGitDiffFile): void {
		return knoxGuiPanels.openGitFile(this, file);
	}

	gitDiffExpanded(): boolean {
		return knoxGuiPanels.gitDiffExpanded(this);
	}

	gitDiffExpandedPinned(): boolean {
		return knoxGuiPanels.gitDiffExpandedPinned(this);
	}

	setGitDiffExpanded(expanded: boolean): void {
		return knoxGuiPanels.setGitDiffExpanded(this, expanded);
	}

	activityPanelExpanded(): boolean {
		return knoxGuiPanels.activityPanelExpanded(this);
	}

	setActivityPanelExpanded(expanded: boolean): void {
		return knoxGuiPanels.setActivityPanelExpanded(this, expanded);
	}

	composerCollapsed(): boolean {
		return knoxGuiPanels.composerCollapsed(this);
	}

	setComposerCollapsed(collapsed: boolean): void {
		return knoxGuiPanels.setComposerCollapsed(this, collapsed);
	}

	dismissCompaction(): void {
		return knoxGuiPanels.dismissCompaction(this);
	}

	dismissInjectedMemories(): void {
		return knoxGuiPanels.dismissInjectedMemories(this);
	}

	jobsPanelExpanded(): boolean {
		return knoxGuiPanels.jobsPanelExpanded(this);
	}

	toggleJobsPanel(): void {
		return knoxGuiPanels.toggleJobsPanel(this);
	}

	async runJobAction(action: 'kill' | 'killAll' | 'dismiss' | 'clear' | 'merge' | 'discard', jobId?: string): Promise<void> {
		return knoxGuiPanels.runJobAction(this, action, jobId);
	}

	async pinInjectedMemory(id: number, pinned: boolean): Promise<void> {
		return knoxGuiPanels.pinInjectedMemory(this, id, pinned);
	}

	async forgetInjectedMemory(id: number): Promise<void> {
		return knoxGuiPanels.forgetInjectedMemory(this, id);
	}

	async mismatchInjectedMemory(id: number): Promise<void> {
		return knoxGuiPanels.mismatchInjectedMemory(this, id);
	}

	async refreshGitDiff(force = false): Promise<void> {
		return knoxGuiPanels.refreshGitDiff(this, force);
	}

	startGitPoll(): void {
		return knoxGuiPanels.startGitPoll(this);
	}

	clearGitPoll(): void {
		return knoxGuiPanels.clearGitPoll(this);
	}

	startHeartbeat(): void {
		return knoxGuiConfig.startHeartbeat(this);
	}

	clearHeartbeat(): void {
		return knoxGuiConfig.clearHeartbeat(this);
	}

	async loadMemoryMode(): Promise<void> {
		return knoxGuiConfig.loadMemoryMode(this);
	}

	async refreshBackgroundJobs(): Promise<void> {
		return knoxGuiPanels.refreshBackgroundJobs(this);
	}

	async injectMemoryContext(userText: string, timeoutMs?: number): Promise<string | undefined> {
		return knoxGuiStream.injectMemoryContext(this, userText, timeoutMs);
	}

	takeRestoreNotice(): string | undefined {
		return knoxGuiStream.takeRestoreNotice(this);
	}

	scheduleLiveMentionSearch(query: string, existing: ReturnType<typeof fileHitToSuggestItem>[]): void {
		return knoxGuiComposer.scheduleLiveMentionSearch(this, query, existing);
	}

	applyHighlightedCode(rec: Record<string, unknown>): void {
		return knoxGuiComposer.applyHighlightedCode(this, rec);
	}

	pushCodeToEdit(rec: Record<string, unknown>): void {
		return knoxGuiComposer.pushCodeToEdit(this, rec);
	}

	loadInputHistory(kind: 'chat' | 'edit'): IKnoxGuiComposerInputHistory {
		return knoxGuiPersistence.loadInputHistory(this, kind);
	}

	saveInputHistory(kind: 'chat' | 'edit', entries: IKnoxGuiInputBlock[][]): void {
		knoxGuiPersistence.saveInputHistory(this, kind, entries);
	}

	noteMainComposerSend(): boolean {
		return knoxGuiPersistence.noteMainComposerSend(this);
	}

	resetPersistedState(): void {
		knoxGuiPersistence.resetPersistedState(this);
	}

	cyclePermissionMode(): void {
		return knoxGuiTools.cyclePermissionMode(this);
	}

	setPermissionMode(mode: KnoxPermissionMode): void {
		return knoxGuiTools.setPermissionMode(this, mode);
	}

	setPlanMode(planMode: boolean): void {
		return knoxGuiTools.setPlanMode(this, planMode);
	}

	executePlan(): void {
		return knoxGuiTools.executePlan(this);
	}

	async runReview(action: 'enable' | 'disable' | 'status' | 'diff' | 'apply' | 'discard', fileUris?: string[]): Promise<void> {
		return knoxGuiPanels.runReview(this, action, fileUris);
	}

	async refreshHooks(action: 'status' | 'clear' | 'test' = 'status'): Promise<void> {
		return knoxGuiPanels.refreshHooks(this, action);
	}

	async openReviewInEditor(fileUri: string): Promise<void> {
		return knoxGuiPanels.openReviewInEditor(this, fileUri);
	}

	async runWorktree(action: 'enter' | 'apply' | 'discard' | 'status'): Promise<void> {
		return knoxGuiPanels.runWorktree(this, action);
	}

	async startBackgroundJob(): Promise<void> {
		return knoxGuiPanels.startBackgroundJob(this);
	}

	async loadMemory(): Promise<void> {
		return knoxGuiMemory.loadMemory(this);
	}

	async hydrateMemoryTab(): Promise<void> {
		return knoxGuiMemory.hydrateMemoryTab(this);
	}

	/** Set by the widget, which owns Memory selection mode. */
	memoryRefreshBlocked: () => boolean = () => false;

	refreshMemoryActiveTab(): void {
		knoxGuiMemory.refreshMemoryActiveTab(this);
	}

	async loadMemoryOverview(options?: { showLoading?: boolean }): Promise<void> {
		return knoxGuiMemory.loadMemoryOverview(this, options);
	}

	async loadMemories(append = false): Promise<void> {
		return knoxGuiMemory.loadMemories(this, append);
	}

	async loadMemorySessions(): Promise<void> {
		return knoxGuiMemory.loadMemorySessions(this);
	}

	async loadMemoryRecipes(): Promise<void> {
		return knoxGuiMemory.loadMemoryRecipes(this);
	}

	/** ORG-043: the auxiliary bar sets this to badge the Knox icon with the CEO inbox count. */
	onOrgInboxCount?: (count: number) => void;

	async loadOrgBoard(options?: { quiet?: boolean }): Promise<void> {
		return knoxGuiOrg.loadOrgBoard(this, options);
	}

	async loadOrgLedger(): Promise<void> {
		return knoxGuiOrg.loadOrgLedger(this);
	}

	setOrgTab(tab: KnoxOrgTabId): void {
		knoxGuiOrg.setOrgTab(this, tab);
	}

	async openOrgArtifact(id: string): Promise<void> {
		return knoxGuiOrg.openOrgArtifact(this, id);
	}

	showOrgTicketDiff(ticketId: string, from: number, to: number): Promise<void> {
		return knoxGuiOrg.showOrgTicketDiff(this, ticketId, from, to);
	}

	closeOrgArtifact(): void {
		knoxGuiOrg.closeOrgArtifact(this);
	}

	setOrgEpicFilter(epicId: string | undefined): void {
		knoxGuiOrg.setOrgEpicFilter(this, epicId);
	}

	async runOrgAction(action: KnoxOrgCeoAction): Promise<boolean> {
		return knoxGuiOrg.runOrgAction(this, action);
	}

	/** ORG-170: org.yaml edits from the settings tab run one at a time. */
	orgConfigQueue: Promise<boolean> = Promise.resolve(true);

	async loadOrgSettings(): Promise<void> {
		return knoxGuiOrgSettings.loadOrgSettings(this);
	}

	async setOrgHostSettings(patch: Partial<IKnoxOrgHostSettings>): Promise<boolean> {
		return knoxGuiOrgSettings.setOrgHostSettings(this, patch);
	}

	async editOrgConfig(ops: KnoxOrgConfigOp[], field?: string): Promise<boolean> {
		return knoxGuiOrgSettings.editOrgConfig(this, ops, field);
	}

	async customizeOrgCharter(name: string): Promise<void> {
		return knoxGuiOrgSettings.customizeOrgCharter(this, name);
	}

	openOrgFile(uri: string): void {
		knoxGuiOrgSettings.openOrgFile(this, uri);
	}

	async runOrgCommand(id: string): Promise<void> {
		return knoxGuiOrgSettings.runOrgCommand(this, id);
	}

	async exportOrgAudit(range: string): Promise<void> {
		return knoxGuiOrgSettings.exportOrgAudit(this, range);
	}

	toggleDepartmentMode(): void {
		knoxGuiOrg.toggleDepartmentMode(this);
	}

	openDepartmentTicket(id: string): void {
		knoxGuiOrg.openDepartmentTicket(this, id);
	}

	async setMemoryRecipeStatus(recipeId: string, status: 'retired' | 'quarantined' | 'candidate' | 'verified'): Promise<void> {
		return knoxGuiMemory.setMemoryRecipeStatus(this, recipeId, status);
	}

	async saveMemoryRecipe(opts?: { checkpointId?: string; intent?: string }): Promise<void> {
		return knoxGuiMemory.saveMemoryRecipe(this, opts);
	}

	async refuseMemoryRecipe(): Promise<void> {
		return knoxGuiMemory.refuseMemoryRecipe(this);
	}

	async patchMemoryRecipe(patch: Parameters<typeof knoxGuiMemory.patchMemoryRecipe>[1]): Promise<boolean> {
		return knoxGuiMemory.patchMemoryRecipe(this, patch);
	}

	selectMemoryRecipe(recipeId: string | undefined): void {
		void knoxGuiMemory.selectMemoryRecipe(this, recipeId);
	}

	openRecipeMemory(recipe: { title: string; memoryId?: number; intentText?: string }): void {
		knoxGuiMemory.openRecipeMemory(this, recipe);
	}

	/** T13: open the Checkpoint Graph focused on a recipe's source snapshot. */
	openRecipeCheckpoint(checkpointId: string): void {
		knoxGuiMemory.openRecipeCheckpoint(this, checkpointId);
	}

	async loadMemorySessionHistory(sessionId: string): Promise<void> {
		return knoxGuiMemory.loadMemorySessionHistory(this, sessionId);
	}

	async searchMemoryBacklogs(query: string): Promise<void> {
		return knoxGuiMemory.searchMemoryBacklogs(this, query);
	}

	async loadMemoryGraph(append = false): Promise<void> {
		return knoxGuiMemory.loadMemoryGraph(this, append);
	}

	async exploreMemoryEntity(entityId: number): Promise<void> {
		return knoxGuiMemory.exploreMemoryEntity(this, entityId);
	}

	async loadMemoryConfig(): Promise<void> {
		return knoxGuiMemory.loadMemoryConfig(this);
	}

	async loadMemoryBrainSettings(): Promise<void> {
		return knoxGuiMemory.loadMemoryBrainSettings(this);
	}

	async setMemoryBrainSettings(patch: Partial<IKnoxGuiState['memoryBrainSettings']>): Promise<void> {
		return knoxGuiMemory.setMemoryBrainSettings(this, patch);
	}

	async resetMemoryExpertConfig(): Promise<void> {
		return knoxGuiMemory.resetMemoryExpertConfig(this);
	}

	async useMemorySessionAsContext(sessionId: string): Promise<void> {
		return knoxGuiMemory.useMemorySessionAsContext(this, sessionId);
	}

	async deleteMemorySession(sessionId: string): Promise<void> {
		return knoxGuiMemory.deleteMemorySession(this, sessionId);
	}

	updateMemoryConfig(key: string, value: unknown): void {
		return knoxGuiMemory.updateMemoryConfig(this, key, value);
	}

	async consolidateMemory(): Promise<void> {
		return knoxGuiMemory.consolidateMemory(this);
	}

	async deleteMemories(ids: string[], bulk?: boolean): Promise<void> {
		return knoxGuiMemory.deleteMemories(this, ids, bulk);
	}

	async archiveMemories(ids: string[], bulk?: boolean): Promise<void> {
		return knoxGuiMemory.archiveMemories(this, ids, bulk);
	}

	async pinMemories(ids: string[], pinned: boolean, bulk?: boolean): Promise<void> {
		return knoxGuiMemory.pinMemories(this, ids, pinned, bulk);
	}

	async createMemory(input: knoxGuiMemory.IKnoxMemoryWriteInput): Promise<boolean> {
		return knoxGuiMemory.createMemory(this, input);
	}

	async updateMemory(input: knoxGuiMemory.IKnoxMemoryWriteInput): Promise<boolean> {
		return knoxGuiMemory.updateMemory(this, input);
	}

	async mismatchMemory(id: string): Promise<boolean> {
		return knoxGuiMemory.mismatchMemory(this, id);
	}

	showMemoryBanner(kind: 'error' | 'notice', banner: { key: string; count?: number } | undefined): void {
		knoxGuiMemory.showMemoryBanner(this, kind, banner);
	}

	async runMemoryMaintenance(action: knoxGuiMemory.KnoxMemoryMaintenanceAction): Promise<void> {
		return knoxGuiMemory.runMemoryMaintenance(this, action);
	}

	async exportMemory(password?: string): Promise<boolean> {
		return knoxGuiMemory.exportMemory(this, password);
	}

	async importMemoryData(data: string, password?: string): Promise<boolean> {
		return knoxGuiMemory.importMemoryData(this, data, password);
	}

	async loadCheckpoints(): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpoints(this);
	}

	runCheckpointGraphAction(action: string): Promise<void> {
		return knoxGuiCheckpoints.runCheckpointGraphAction(this, action);
	}

	applyCodeFromChat(): void {
		return knoxGuiStream.applyCodeFromChat(this);
	}

	openSettingsOverlay(): void {
		return knoxGuiModels.openSettingsOverlay(this);
	}

	setCheckpointTab(tab: KnoxCheckpointPanelTab): void {
		return knoxGuiCheckpoints.setCheckpointTab(this, tab);
	}

	async openRestorePreview(checkpointId: string, rewindMemory = false): Promise<void> {
		return knoxGuiCheckpoints.openRestorePreview(this, checkpointId, rewindMemory);
	}

	closeCheckpointDialog(): void {
		return knoxGuiCheckpoints.closeCheckpointDialog(this);
	}

	toggleRestorePath(relativePath: string, checked: boolean): void {
		return knoxGuiCheckpoints.toggleRestorePath(this, relativePath, checked);
	}

	toggleRestoreAll(checked: boolean): void {
		return knoxGuiCheckpoints.toggleRestoreAll(this, checked);
	}

	async restoreSelectedFiles(): Promise<void> {
		return knoxGuiCheckpoints.restoreSelectedFiles(this);
	}

	async restoreAllFiles(): Promise<void> {
		return knoxGuiCheckpoints.restoreAllFiles(this);
	}

	async toggleRestoreDiff(): Promise<void> {
		return knoxGuiCheckpoints.toggleRestoreDiff(this);
	}

	openCompare(checkpointId: string): void {
		return knoxGuiCheckpoints.openCompare(this, checkpointId);
	}

	async openCompareDialog(leftId: string, rightId: string): Promise<void> {
		return knoxGuiCheckpoints.openCompareDialog(this, leftId, rightId);
	}

	async loadCheckpointConfig(): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpointConfig(this);
	}

	patchCheckpointConfig(partial: Partial<typeof DEFAULT_CHECKPOINT_CONFIG>): void {
		return knoxGuiCheckpoints.patchCheckpointConfig(this, partial);
	}

	async saveCheckpointConfig(): Promise<void> {
		return knoxGuiCheckpoints.saveCheckpointConfig(this);
	}

	resetCheckpointConfigToDefaults(): void {
		return knoxGuiCheckpoints.resetCheckpointConfigToDefaults(this);
	}

	cancelCheckpointConfig(): void {
		return knoxGuiCheckpoints.cancelCheckpointConfig(this);
	}

	async loadCheckpointDashboard(): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpointDashboard(this);
	}

	async loadCheckpointAnalysis(checkpointId?: string): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpointAnalysis(this, checkpointId);
	}

	async loadCheckpointAnalysisGroups(): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpointAnalysisGroups(this);
	}

	async loadShareBundles(showLoading?: boolean): Promise<void> {
		return knoxGuiCheckpoints.loadShareBundles(this, showLoading);
	}

	async shareCheckpoints(): Promise<void> {
		return knoxGuiCheckpoints.shareCheckpoints(this);
	}

	async importShareBundle(filePath: string): Promise<void> {
		return knoxGuiCheckpoints.importShareBundle(this, filePath);
	}

	async revealShareBundle(filePath: string): Promise<void> {
		return knoxGuiCheckpoints.revealShareBundle(this, filePath);
	}

	async loadPendingFiles(): Promise<void> {
		return knoxGuiPanels.loadPendingFiles(this);
	}

	async applyBatchDiff(kind: 'acceptAll' | 'rejectAll' | 'acceptSelected' | 'rejectSelected', fileUris?: string[]): Promise<void> {
		return knoxGuiPanels.applyBatchDiff(this, kind, fileUris);
	}

	openAddModel(role: KnoxModelRole = 'chat', options?: { bulk?: boolean }): void {
		return knoxGuiModels.openAddModel(this, role, options);
	}

	closeAddModelModal(): void {
		return knoxGuiModels.closeAddModelModal(this);
	}

	applyOAuthStatus(data: unknown): void {
		return knoxGuiModels.applyOAuthStatus(this, data);
	}

	applyOpenRouterOAuthStatus(data: unknown): void {
		return knoxGuiModels.applyOpenRouterOAuthStatus(this, data);
	}

	loadAddModelCatalogs(): void {
		return knoxGuiModels.loadAddModelCatalogs(this);
	}

	async loadOAuthStatus(): Promise<void> {
		return knoxGuiModels.loadOAuthStatus(this);
	}

	async loadOpenRouterOAuthStatus(): Promise<void> {
		return knoxGuiModels.loadOpenRouterOAuthStatus(this);
	}

	async loadKnoxChatModels(): Promise<void> {
		return knoxGuiModels.loadKnoxChatModels(this);
	}

	async loadOpenRouterModels(): Promise<void> {
		return knoxGuiModels.loadOpenRouterModels(this);
	}

	async addConfiguredModel(providerId: string, pack: IKnoxGuiAddModelPackage, extras?: { dimensionChoices?: string[]; selectedProvider?: string }): Promise<void> {
		return knoxGuiModels.addConfiguredModel(this, providerId, pack, extras);
	}

	async loadReasoningEffortPrefs(): Promise<void> {
		return knoxGuiConfig.loadReasoningEffortPrefs(this);
	}

	schedulePendingFilesReload(): void {
		return knoxGuiPanels.schedulePendingFilesReload(this);
	}

	async pinCheckpoint(checkpointId: string, pinned: boolean): Promise<void> {
		return knoxGuiCheckpoints.pinCheckpoint(this, checkpointId, pinned);
	}

	async loadMoreCheckpoints(): Promise<void> {
		return knoxGuiCheckpoints.loadMoreCheckpoints(this);
	}

	async saveCheckpointGraphUi(partial: Partial<IKnoxGuiState['checkpointGraphUi']>): Promise<void> {
		return knoxGuiCheckpoints.saveCheckpointGraphUi(this, partial);
	}

	async setCheckpointBranchFilter(filter: { branchIds?: string[]; activeBranchOnly?: boolean }): Promise<void> {
		return knoxGuiCheckpoints.setCheckpointBranchFilter(this, filter);
	}

	async setCheckpointWorkspace(path: string): Promise<void> {
		return knoxGuiCheckpoints.setCheckpointWorkspace(this, path);
	}

	async deleteSelectedCheckpoints(ids: string[]): Promise<void> {
		return knoxGuiCheckpoints.deleteSelectedCheckpoints(this, ids);
	}

	async loadCheckpointList(options?: { append?: boolean }): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpointList(this, options);
	}

	async loadCheckpointTimeline(): Promise<void> {
		return knoxGuiCheckpoints.loadCheckpointTimeline(this);
	}

	async ensureCheckpointHead(): Promise<void> {
		return knoxGuiCheckpoints.ensureCheckpointHead(this);
	}

	async createCheckpointBranch(name: string, baseCheckpointId: string): Promise<string | undefined> {
		return knoxGuiCheckpoints.createCheckpointBranch(this, name, baseCheckpointId);
	}

	async switchCheckpointBranch(branchId: string): Promise<knoxGuiCheckpoints.CheckpointGraphMutationResult | undefined> {
		return knoxGuiCheckpoints.switchCheckpointBranch(this, branchId);
	}

	async checkoutCheckpoint(checkpointId: string): Promise<knoxGuiCheckpoints.CheckpointGraphMutationResult | undefined> {
		return knoxGuiCheckpoints.checkoutCheckpoint(this, checkpointId);
	}

	async cherryPickCheckpoint(checkpointId: string): Promise<knoxGuiCheckpoints.CheckpointGraphMutationResult | undefined> {
		return knoxGuiCheckpoints.cherryPickCheckpoint(this, checkpointId);
	}

	async revertCheckpointNode(checkpointId: string): Promise<knoxGuiCheckpoints.CheckpointGraphMutationResult | undefined> {
		return knoxGuiCheckpoints.revertCheckpoint(this, checkpointId);
	}

	async materializeWorktree(checkpointId: string): Promise<void> {
		return knoxGuiCheckpoints.materializeWorktree(this, checkpointId);
	}
}
