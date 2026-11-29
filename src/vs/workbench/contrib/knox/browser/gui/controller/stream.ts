/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { knoxGuiContextUsageFromLog, knoxGuiResolveContextLimit } from '../../../common/knoxGuiContextMeter.js';
import { knoxGuiTurnIsActive } from '../../../common/knoxGuiChrome.js';
import type { KnoxGuiController } from '../../knoxGuiController.js';
import { AUTO_CONTEXT_TIMEOUT_MS, MEMORY_BUILD_TIMEOUT_MS, asRecord, asArray, contextItemFromRaw, withTimeout } from './helpers.js';
import { CancellationToken, CancellationTokenSource } from '../../../../../../base/common/cancellation.js';
import { generateUuid } from '../../../../../../base/common/uuid.js';
import { expandPromptSlashCommand, isPromptBasedSlashCommand, parseLeadingSlash } from '../../../common/knoxGuiChat.js';
import { collectLatestTaskPlanSnapshot, parseInjectedMemories } from '../../../common/knoxGuiPanels.js';
import { knoxGuiMissingSymbolUris, knoxGuiParseSymbolMap, nextCodeBlockToApply, knoxGuiStreamErrorFromState, pendingApplyStates } from '../../../common/knoxGuiTranscript.js';
import { extractMentionsFromDoc, extractSlashFromDoc, inputDocFromPlainText, inputDocToPlainText, knoxGuiPendingToolBlocksSubmit, knoxGuiShouldBlockSubmit, mentionContextProviderName, resolveComposerSlashCommand, slashCommandBareName, submitUsesActiveFile, useActiveFileFromDefaultContext } from '../../../common/knoxGuiInput.js';
import { editSendPromptPayload, knoxGuiMultifileEditPrompt, shouldSendEditPrompt } from '../../../common/knoxGuiEdit.js';
import { IKnoxGuiContextItem, IKnoxGuiHistoryItem, IKnoxGuiRecipeDecision, IKnoxGuiState, IKnoxGuiToolCall } from '../../../common/knoxGuiState.js';
import { IKnoxCoreChatHistoryItem, IKnoxCoreChatMessage, IKnoxGuiStreamText, knoxGuiAccumulateChunk, knoxGuiChunkToolCalls, knoxGuiEmptyStreamText, knoxGuiExecuteDoomCalls, knoxGuiFlushStreamText, knoxGuiShouldSplitForTools, knoxGuiFallbackMessages, knoxGuiFormatTurnInject, knoxGuiHistoryToCoreHistory, knoxGuiMemoryGoal, knoxGuiShouldContinueTurn, knoxGuiToolIsSettled, knoxGuiTurnMessages, knoxGuiTurnTools } from '../../../common/knoxGuiAgentRequest.js';
import { knoxGuiDequeue, knoxGuiEnqueue, knoxGuiNextToDrain } from '../../../common/knoxGuiQueue.js';
import { knoxGuiT } from '../knoxGuiI18n.js';
import { parseMemoryRecipeCapture } from '../../../common/knoxGuiMemory.js';
import { cancelRecipeChoice, resolveRecipeDecision } from './recipe.js';
import { routeToDepartment } from './org.js';
import { isSharedTurnActive, runSharedTurn, sharedLoopEligible } from './sharedTurn.js';


/** Core `llm/streamChat` legacySlashCommandData: built-ins with a `run()` (commit, share, http, …). */
interface IKnoxGuiLegacySlash {
	command: { name: string; description: string };
	/** Full user text, slash included (`getSlashCommandForInput`). */
	input: string;
	historyIndex: number;
	contextItems: IKnoxCoreChatHistoryItem['contextItems'];
	selectedCode: Array<{ filepath: string; range?: unknown }>;
}

export async function submit(controller: KnoxGuiController, starterPrompt?: string, modifiers?: { noContext?: boolean; altKey?: boolean; index?: number; doc?: ReturnType<typeof inputDocFromPlainText>; images?: string[] }): Promise<void> {
	const resubmitting = typeof modifiers?.index === 'number';
	// K-042: typing while the agent runs queues the message instead of dropping it.
	if (starterPrompt === undefined && modifiers === undefined && knoxGuiTurnIsActive(controller.store.state) && controller.store.state.mode !== 'edit' && enqueueCurrentInput(controller)) {
		return;
	}
	if (starterPrompt === undefined) {
		controller.store.patch({ executePlanTurn: false });
	}
	if (resubmitting && (controller.store.state.isStreaming || knoxGuiPendingToolBlocksSubmit({
		isStreaming: false,
		history: controller.store.state.history,
	}))) {
		controller.cancel();
	}
	const doc = modifiers?.doc ?? (starterPrompt ? inputDocFromPlainText(starterPrompt) : controller.store.state.inputDoc);
	const images = starterPrompt ? [] : (modifiers?.images ?? [
		...controller.store.state.images.map(image => image.imageUrl),
		...controller.store.state.historicalImages,
	].filter((url, index, all) => all.indexOf(url) === index));
	const blockState = {
		...controller.store.state,
		input: starterPrompt ?? inputDocToPlainText(doc),
		images: images.map(imageUrl => ({ name: 'image', imageUrl })),
		resubmitting,
	};
	if (knoxGuiShouldBlockSubmit(blockState)) {
		return;
	}
	let text = inputDocToPlainText(doc).trim();
	const slashName = extractSlashFromDoc(doc) ?? parseLeadingSlash(text)?.name;
	const slashRest = slashName ? (parseLeadingSlash(text)?.rest ?? text.replace(new RegExp(`^/${slashName}\\s*`), '')) : '';
	let legacySlash: IKnoxGuiLegacySlash['command'] | undefined;
	let autonomousGoal: string | undefined;
	if (slashName) { // KN-374: KN-304 builtins + YAML / .prompt expansion
		const command = resolveComposerSlashCommand(slashName, controller.store.state.slashCommands);
		if (command && isPromptBasedSlashCommand(command) && command.prompt) {
			text = expandPromptSlashCommand(command.prompt, slashRest);
		} else if (command && slashCommandBareName(command.name) === 'autonomous') {
			autonomousGoal = slashRest.trim();
		} else if (command) {
			legacySlash = { name: command.name, description: command.description };
		}
	}
	const useActive = useActiveFileFromDefaultContext(controller.store.state.defaultContext);
	const noContext = modifiers?.noContext ?? !submitUsesActiveFile(useActive, Boolean(modifiers?.altKey));
	controller.turnNoContext = noContext;
	if (shouldSendEditPrompt(controller.store.state)) {
		controller.store.patch({ isGatheringContext: true });
		const gathered = await controller.gatherContext(doc, text, true);
		const prompt = [...gathered.items.map(item => item.content), text].filter(Boolean).join('\n\n');
		const code = controller.store.state.codeToEdit[0];
		controller.messenger.post('edit/sendPrompt', editSendPromptPayload(prompt, code, controller.store.state.modelTitle ?? ''));
		controller.store.setInput('');
		controller.store.patch({
			images: [],
			historicalImages: [],
			editingUserIndex: undefined,
			isGatheringContext: false,
			autoScroll: true,
			editStatus: 'streaming',
			editPreviousInputs: [...controller.store.state.editPreviousInputs, prompt],
		});
		controller.closeSuggest();
		return;
	}
	const userItem: IKnoxGuiHistoryItem = {
		id: generateUuid(),
		role: 'user',
		content: text,
		images: images.length ? images : undefined,
		inputDoc: doc,
		contextItems: controller.store.state.contextItems.length ? [...controller.store.state.contextItems] : undefined,
		promptPreamble: controller.store.state.mode === 'edit' ? knoxGuiMultifileEditPrompt(controller.store.state.codeToEdit) : undefined,
		createdAt: new Date().toISOString(),
	};
	const editing = modifiers?.index ?? controller.store.state.editingUserIndex;
	if (typeof editing === 'number' && editing >= 0) {
		controller.store.patch({ history: controller.store.state.history.slice(0, editing).concat(userItem) });
	} else {
		controller.store.appendHistory(userItem);
		controller.store.setInput('');
		controller.store.patch({ images: [], historicalImages: [] });
	}
	controller.store.patch({ editingUserIndex: undefined, autoScroll: true, isGatheringContext: true, streamError: undefined, recipeDecision: undefined, toolLoopSteps: 0 });
	controller.closeSuggest();
	controller.ensureSessionId();
	if (!controller.store.state.sessionTitle) {
		const title = controller.sessionTitleFallback();
		controller.store.patch({ sessionTitle: title });
		controller.store.syncSessionTab(controller.store.state.sessionId, title);
	}
	controller.turnAborted = false;
	controller.turnActive = true;
	controller.turnInject = undefined;
	controller.turnRecipeHint = undefined;
	controller.store.setStreaming(true);
	controller.store.appendHistory({ id: generateUuid(), role: 'assistant', content: '', createdAt: new Date().toISOString() });
	try {
		// ORG-045: Department mode hands the request to intake before any turn bookkeeping; L0 falls through.
		if (controller.store.state.departmentMode && autonomousGoal === undefined && !legacySlash && !resubmitting) {
			if (await routeToDepartment(controller, text)) {
				await controller.saveCurrentSession({ generateTitle: true });
				return;
			}
		}
		const gathered = await controller.gatherContext(doc, text, noContext);
		if (gathered.items.length) {
			controller.patchHistoryItem(userItem.id, { contextItems: gathered.items });
		}
		const memoryTimeout = await startTurn(controller, text);
		if (autonomousGoal !== undefined) {
			controller.store.patch({ isGatheringContext: false });
			if (!controller.turnAborted) {
				await runAutonomous(controller, autonomousGoal);
			}
			return;
		}
		// MC-30 / MC-35: a verified recipe may finish the turn without a model call.
		if (await resolveRecipeDecision(controller) === 'done') {
			await controller.saveCurrentSession({ generateTitle: true });
			finishTurn(controller);
			return;
		}
		if (controller.turnAborted) {
			return;
		}
		const memory = await controller.injectMemoryContext(text, memoryTimeout);
		const inject = [knoxGuiFormatTurnInject(memory, controller.takeRestoreNotice()), controller.turnRecipeHint].filter(Boolean).join('\n\n') || undefined;
		controller.turnInject = inject ? { sessionId: controller.store.state.sessionId, content: inject } : undefined;
		controller.store.patch({ isGatheringContext: false });
		if (!controller.turnAborted) {
			await runRound(controller, legacySlash && {
				command: legacySlash,
				input: text,
				historyIndex: controller.store.state.history.findIndex(item => item.id === userItem.id),
				contextItems: knoxGuiHistoryToCoreHistory([{ ...userItem, contextItems: gathered.items }])[0]?.contextItems ?? [],
				selectedCode: controller.store.state.codeToEdit.map(code => ({ filepath: code.filepath, range: code.range })),
			});
		}
	} finally {
		controller.turnActive = false;
		if (!isSharedTurnActive(controller) && !isAutonomousRunning(controller)) {
			controller.store.setStreaming(false);
			finishThinking(controller);
		}
		controller.store.patch({ isGatheringContext: false });
		void controller.refreshGitDiff(true);
		if (controller.store.state.worktree.enabled) {
			void controller.runWorktree('status');
		}
		if (controller.store.state.review.enabled) {
			void controller.runReview('status');
		}
		drainMessageQueue(controller);
	}
}

/** K-042: moves the composer text (and images) into the session queue. False when there is nothing to queue. */
export function enqueueCurrentInput(controller: KnoxGuiController): boolean {
	const state = controller.store.state;
	const text = inputDocToPlainText(state.inputDoc).trim();
	const images = state.images.map(image => image.imageUrl);
	if (!text && !images.length) {
		return false;
	}
	controller.store.patch({
		messageQueue: knoxGuiEnqueue(state.messageQueue, { id: generateUuid(), sessionId: state.sessionId, text, images: images.length ? images : undefined, createdAt: Date.now() }),
	});
	controller.store.setInput('');
	controller.store.patch({ images: [], historicalImages: [] });
	controller.closeSuggest();
	return true;
}

export function removeQueuedMessage(controller: KnoxGuiController, id: string): void {
	controller.store.patch({ messageQueue: knoxGuiDequeue(controller.store.state.messageQueue, id) });
}

/** After a turn ended by itself, send the next queued message of this session. Stop never triggers it. */
function drainMessageQueue(controller: KnoxGuiController): void {
	const state = controller.store.state;
	const next = knoxGuiNextToDrain(state.messageQueue, state.sessionId, {
		aborted: controller.turnAborted,
		blockedByPendingTool: knoxGuiPendingToolBlocksSubmit({ isStreaming: false, history: state.history }),
		hasError: Boolean(state.streamError),
		isStreaming: knoxGuiTurnIsActive(state),
	});
	if (!next) {
		return;
	}
	removeQueuedMessage(controller, next.id);
	void controller.submit(undefined, { doc: inputDocFromPlainText(next.text), images: next.images ?? [] });
}

/** "Interrupt and send": stop the running turn, then send this queued message first. */
export async function sendQueuedMessageNow(controller: KnoxGuiController, id: string): Promise<void> {
	const state = controller.store.state;
	const queued = state.messageQueue.find(message => message.id === id);
	if (!queued) {
		return;
	}
	controller.store.patch({ messageQueue: knoxGuiDequeue(state.messageQueue, id) });
	if (knoxGuiTurnIsActive(state)) {
		controller.cancel();
	}
	await controller.submit(undefined, { doc: inputDocFromPlainText(queued.text), images: queued.images ?? [] });
}

/** `streamResponse.ts` trackSession + user recordMessage; returns the memory build timeout. */
async function startTurn(controller: KnoxGuiController, userMessage: string): Promise<number> {
	try {
		const result = await withTimeout(controller.messenger.request<{ memoryBuildTimeoutMs?: number; recipeDecision?: IKnoxGuiRecipeDecision; recipeHint?: string }>('knox/startTurn', {
			sessionId: controller.store.state.sessionId,
			title: controller.store.state.sessionTitle ?? '',
			userMessage,
			permissionMode: controller.store.state.permissionMode,
		}), MEMORY_BUILD_TIMEOUT_MS);
		if (result?.recipeDecision) {
			controller.store.patch({ recipeDecision: result.recipeDecision });
		}
		if (typeof result?.recipeHint === 'string' && result.recipeHint) {
			controller.turnRecipeHint = result.recipeHint;
		}
		if (typeof result?.memoryBuildTimeoutMs === 'number') {
			return result.memoryBuildTimeoutMs;
		}
	} catch {
		// memory tracking is best-effort
	}
	return MEMORY_BUILD_TIMEOUT_MS;
}

/**
 * `startAutonomousLoop.ts`: core runs the loop; tool and text events arrive as
 * `brain/memoryEvent` and land in the trailing assistant item. The final result
 * is appended unless the streamed text already contains it.
 */
async function runAutonomous(controller: KnoxGuiController, goal: string): Promise<void> {
	const language = controller.store.state.language;
	if (!goal) {
		controller.store.patch({ streamError: knoxGuiStreamErrorFromState(new Error('Usage: /autonomous <goal description>'), controller.store.state) });
		return;
	}
	const state = controller.store.state;
	controller.store.patch({ autonomous: { iteration: 0, status: 'running', max: 0, goal } });
	let result: { final_result?: string; iterations?: number; cancelled?: boolean } | undefined;
	const settle = (cancelled: boolean) => {
		const loop = controller.store.state.autonomous;
		if (loop?.status === 'running') {
			const iteration = typeof result?.iterations === 'number' ? result.iterations : loop.iteration;
			controller.store.patch({ autonomous: { ...loop, iteration, status: cancelled ? 'cancelled' : 'completed' } });
		}
	};
	try {
		result = await controller.messenger.request<{ final_result?: string; iterations?: number; cancelled?: boolean }>('brain/runAutonomousLoop', {
			sessionId: state.sessionId,
			goal,
			modelTitle: state.modelTitle,
			permissionMode: state.permissionMode,
			toolSettings: state.toolSettings,
			sessionAllowlist: state.sessionToolAllowlist,
		});
	} catch (error) {
		settle(true);
		if (!controller.turnAborted) {
			const message = error instanceof Error && error.message ? error.message : knoxGuiT(language, 'autonomousLoopFailed');
			controller.store.patch({ streamError: knoxGuiStreamErrorFromState(new Error(message), controller.store.state) });
		}
		return;
	}
	settle(Boolean(result?.cancelled) || controller.turnAborted);
	if (controller.turnAborted) {
		return;
	}
	const summary = result?.final_result || knoxGuiT(language, 'autonomousLoopCompleted');
	const history = controller.store.state.history.slice();
	const index = history.length - 1;
	const last = history[index];
	if (last?.role === 'assistant' && !last.content.includes(summary.trim())) {
		history[index] = { ...last, content: last.content ? `${last.content}\n\n${summary}` : summary };
		controller.store.patch({ history });
	}
	await controller.saveCurrentSession({ generateTitle: true });
	finishTurn(controller);
}

export function isAutonomousRunning(controller: KnoxGuiController): boolean {
	return controller.store.state.autonomous?.status === 'running';
}

/** `PermissionActionButtons.tsx`: while `/autonomous` runs, core owns the pending call. */
export function resolveAutonomousTool(controller: KnoxGuiController, id: string, allow: boolean, always?: boolean): void {
	controller.messenger.post('brain/resolveAutonomousTool', { sessionId: controller.store.state.sessionId, callId: id, allow, always });
}

/** `streamThunkWrapper.tsx` outermost exit: assistant recordMessage + post-turn memory. */
export function finishTurn(controller: KnoxGuiController): void {
	const history = controller.store.state.history;
	void controller.messenger.request('knox/finishTurn', {
		sessionId: controller.store.state.sessionId,
		title: controller.store.state.sessionTitle ?? '',
		...knoxGuiTurnMessages(history),
		turnTools: knoxGuiTurnTools(history),
		allowCommandRecipes: controller.store.state.executePlanTurn === true,
	}).then(raw => {
		const parsed = parseMemoryRecipeCapture(raw);
		if (parsed) {
			controller.store.patch({ memoryRecipeCapture: parsed, executePlanTurn: false });
		} else {
			controller.store.patch({ executePlanTurn: false });
		}
	}, () => {
		controller.store.patch({ executePlanTurn: false });
	});
}

/**
 * Messages and tools come from the host (`constructMessages`, system injects,
 * `selectAgentTools`, max steps, doom loop). A host without the handler gets a
 * flat transcript and no tools.
 */
async function buildAgentRequest(controller: KnoxGuiController): Promise<{ messages: IKnoxCoreChatMessage[]; tools: unknown[] }> {
	const state = controller.store.state;
	const history = knoxGuiHistoryToCoreHistory(state.history);
	const injectedContext = controller.turnInject?.sessionId === state.sessionId ? controller.turnInject.content : undefined;
	const seedSessionDoom = controller.seedSessionDoom;
	controller.seedSessionDoom = false;
	try {
		const result = await controller.messenger.request<{ messages?: IKnoxCoreChatMessage[]; tools?: unknown[] }>('knox/buildAgentRequest', {
			history,
			sessionId: state.sessionId,
			injectedContext,
			includeTools: false,
			toolSettings: state.toolSettings,
			excludedGroups: state.toolGroupExcluded,
			dropSearchWeb: (state.webSearchSupported && state.webSearchEnabled) || !state.modelTitle,
			toolLoopSteps: state.toolLoopSteps,
			turnToolCalls: knoxGuiExecuteDoomCalls(state.history, seedSessionDoom),
		});
		if (Array.isArray(result?.messages)) {
			return { messages: result.messages, tools: Array.isArray(result.tools) ? result.tools : [] };
		}
	} catch {
		// fall through to the local transcript
	}
	return { messages: knoxGuiFallbackMessages(history, injectedContext), tools: [] };
}

export interface IKnoxGuiThinkingMeta {
	/** Reasoning is still streaming; reply text or `</think>` ends it. */
	active: boolean;
	redactedThinking?: string;
	thinkingSignature?: string;
}

/** Keep Cancel available while tokens or thinking still arrive after `isStreaming` was cleared. */
export function ensureTurnStreaming(controller: KnoxGuiController): void {
	if (!controller.turnAborted && !controller.store.state.isStreaming) {
		controller.store.setStreaming(true);
	}
}

export function applyLiveStreamUpdate(controller: KnoxGuiController, value: {
	content: string;
	toolCalls: IKnoxGuiToolCall[];
	thinking?: string;
	thinkingMeta?: IKnoxGuiThinkingMeta;
}): void {
	const history = controller.store.state.history.slice();
	for (let i = history.length - 1; i >= 0; i--) {
		if (history[i].role !== 'assistant') {
			continue;
		}
		const current = history[i];
		const now = Date.now();
		const active = value.thinking
			? (value.thinkingMeta?.active ?? true)
			: current.thinkingActive;
		history[i] = {
			...current,
			content: value.content,
			toolCalls: value.toolCalls ?? current.toolCalls,
			...(value.thinking ? {
				thinking: value.thinking,
				thinkingActive: active,
				thinkingStartAt: current.thinkingStartAt ?? now,
				thinkingEndAt: active ? undefined : current.thinkingEndAt ?? now,
				...(value.thinkingMeta?.redactedThinking ? { redactedThinking: value.thinkingMeta.redactedThinking } : {}),
				...(value.thinkingMeta?.thinkingSignature ? { thinkingSignature: value.thinkingMeta.thinkingSignature } : {}),
			} : {}),
		};
		const patch: Partial<IKnoxGuiState> = { history };
		if (!controller.turnAborted && !controller.store.state.isStreaming) {
			patch.isStreaming = true;
		}
		controller.store.patch(patch);
		return;
	}
	controller.store.appendHistory({ id: generateUuid(), role: 'assistant', content: value.content, toolCalls: value.toolCalls });
	ensureTurnStreaming(controller);
}

export function streamUpdate(acc: IKnoxGuiStreamText, toolCalls: IKnoxGuiToolCall[]) {
	return {
		content: acc.content,
		toolCalls: toolCalls.slice(),
		thinking: acc.thinking || undefined,
		thinkingMeta: {
			active: acc.inThinkTag || (!acc.content && !toolCalls.length),
			redactedThinking: acc.redactedThinking,
			thinkingSignature: acc.thinkingSignature,
		},
	};
}

async function streamRound(controller: KnoxGuiController, token: CancellationToken, legacySlash?: IKnoxGuiLegacySlash): Promise<IKnoxGuiToolCall[]> {
	const request = await buildAgentRequest(controller);
	const state = controller.store.state;
	let acc = knoxGuiEmptyStreamText();
	const toolCalls: IKnoxGuiToolCall[] = [];
	const stream = controller.messenger.streamRequest<Record<string, unknown>>('llm/streamChat', {
		messages: request.messages,
		title: state.modelTitle,
		legacySlashCommandData: legacySlash,
		completionOptions: {
			...(request.tools.length ? { tools: request.tools } : {}),
			...(state.reasoningEfforts.length && state.reasoningEffort ? { reasoningEffort: state.reasoningEffort } : {}),
			...(state.webSearchSupported ? { webSearch: state.webSearchEnabled } : {}),
		},
	}, token);
	let next = await stream.next();
	while (!next.done) {
		for (const chunk of next.value) {
			const incoming = knoxGuiChunkToolCalls(chunk);
			knoxGuiAccumulateChunk(acc, chunk);
			if (knoxGuiShouldSplitForTools(acc, toolCalls.length > 0, incoming.length)) {
				knoxGuiFlushStreamText(acc);
				controller.streamCoalescer.enqueue(streamUpdate(acc, []));
				controller.streamCoalescer.flush();
				controller.finishThinking();
				controller.store.appendHistory({ id: generateUuid(), role: 'assistant', content: '', createdAt: new Date().toISOString() });
				acc = knoxGuiEmptyStreamText();
			}
			controller.mergeToolCalls(toolCalls, incoming);
			controller.streamCoalescer.enqueue(streamUpdate(acc, toolCalls));
		}
		next = await stream.next();
	}
	knoxGuiFlushStreamText(acc);
	controller.streamCoalescer.enqueue(streamUpdate(acc, toolCalls));
	controller.streamCoalescer.flush();
	await hydrateLastAssistant(controller, acc, toolCalls, request.tools.length > 0);
	controller.finalizeGeneratingTools(toolCalls);
	controller.store.updateLastAssistant(acc.content, toolCalls);
	controller.finishThinking();
	recordPromptLog(controller, next.value);
	return toolCalls;
}

/**
 * `hydrateLastAssistant` + `recoverTextToolCalls`: leaked DSML/XML tool
 * markup is stripped from the reply. Host `hydrateAssistantTextToolCalls`
 * promotes parsed calls when existing streamed calls have no names.
 */
export async function hydrateLastAssistant(controller: KnoxGuiController, acc: IKnoxGuiStreamText, toolCalls: IKnoxGuiToolCall[], allowTools: boolean): Promise<void> {
	if (!acc.content.includes('<')) {
		return;
	}
	try {
		const result = await controller.messenger.request<{ content?: string; toolCalls?: unknown[] }>('knox/hydrateAssistant', {
			content: acc.content,
			toolCalls: toolCalls.map(call => ({ id: call.id, type: 'function', function: { name: call.name, arguments: call.arguments } })),
		});
		if (typeof result?.content !== 'string') {
			return;
		}
		acc.content = result.content;
		if (allowTools && Array.isArray(result.toolCalls) && result.toolCalls.length) {
			const named = toolCalls.filter(call => call.name);
			if (!named.length) {
				toolCalls.length = 0;
				controller.mergeToolCalls(toolCalls, result.toolCalls);
			}
		}
	} catch {
		// host without the handler keeps the streamed text
	}
}

/** `runGuiAgentLoop.ts` onPromptLog: keep the log on the reply. */
export function recordPromptLog(controller: KnoxGuiController, value: unknown): void {
	const log = asRecord(value);
	if (!log || (typeof log.prompt !== 'string' && typeof log.completion !== 'string')) {
		return;
	}
	const state = controller.store.state;
	const usageRec = asRecord(log.usage);
	const usage = usageRec ? {
		promptTokens: typeof usageRec.promptTokens === 'number' ? usageRec.promptTokens : undefined,
		completionTokens: typeof usageRec.completionTokens === 'number' ? usageRec.completionTokens : undefined,
	} : undefined;
	const entry = {
		modelTitle: typeof log.modelTitle === 'string' ? log.modelTitle : state.modelTitle,
		prompt: typeof log.prompt === 'string' ? log.prompt : undefined,
		completion: typeof log.completion === 'string' ? log.completion : undefined,
		usage: usage?.promptTokens !== undefined || usage?.completionTokens !== undefined ? usage : undefined,
	};
	const selected = state.models.find(item => item.title === state.modelTitle);
	const contextUsage = knoxGuiContextUsageFromLog(
		log,
		knoxGuiResolveContextLimit(selected?.model, [state.knoxChatModels, state.openrouterModels]),
		state.sessionId,
	);
	if (contextUsage) {
		controller.store.patch({ contextUsage });
	}
	const history = controller.store.state.history.slice();
	for (let i = history.length - 1; i >= 0; i--) {
		if (history[i].role === 'assistant') {
			history[i] = { ...history[i], promptLogs: [...(history[i].promptLogs ?? []), entry] };
			controller.store.patch({ history });
			break;
		}
	}
}

/**
 * One model round. Tool calls are resolved (auto-approved ones run now) and
 * the turn continues once every call has a result; otherwise it waits for the
 * user. A round without tool calls ends the turn.
 */
async function runRound(controller: KnoxGuiController, legacySlash?: IKnoxGuiLegacySlash): Promise<void> {
	controller.streamCancel?.dispose();
	const cancel = new CancellationTokenSource();
	controller.streamCancel = cancel;
	try {
		if (sharedLoopEligible(controller, Boolean(legacySlash))) {
			await runSharedTurn(controller);
			return;
		}
		// Models without tools and legacy slash commands: one tool-free stream.
		await streamRound(controller, cancel.token, legacySlash);
		if (controller.turnAborted) {
			return;
		}
		await controller.ensureCheckpointForLastAssistant();
		await controller.saveCurrentSession({ generateTitle: true });
		finishTurn(controller);
	} catch (error) {
		controller.finishThinking();
		if (!controller.turnAborted) {
			controller.store.patch({ streamError: knoxGuiStreamErrorFromState(error, controller.store.state) });
		}
		controller.cancelInFlightTools();
	} finally {
		controller.streamCoalescer.flush();
		if (!isSharedTurnActive(controller) && !isAutonomousRunning(controller)) {
			controller.store.setStreaming(false);
			finishThinking(controller);
		}
	}
}

export function cancel(controller: KnoxGuiController): void { // cancelStream.ts
	controller.turnAborted = true;
	controller.sharedTurn?.resolveDone?.();
	cancelRecipeChoice(controller);
	controller.streamCancel?.cancel();
	controller.messenger.post('abort', undefined);
	controller.messenger.post('tools/cancel', { sessionId: controller.store.state.sessionId });
	controller.streamCoalescer.flush();
	controller.store.setStreaming(false);
	controller.finishThinking();
	controller.cancelInFlightTools();
	const history = controller.store.state.history;
	const last = history[history.length - 1];
	if (last?.role === 'assistant' && !last.content.trim() && !last.toolCalls?.length && !last.thinking) {
		controller.store.patch({ history: history.slice(0, -1) });
	}
	void controller.runJobAction('killAll');
	for (const apply of controller.store.state.applyStates.filter(item => item.status === 'streaming' && item.filepath)) {
		controller.messenger.post('rejectDiff', { streamId: apply.streamId, filepath: apply.filepath });
	}
	if (controller.store.state.autonomous?.status === 'running') {
		controller.store.patch({ autonomous: { ...controller.store.state.autonomous, status: 'cancelled' } });
	}
	controller.messenger.post('brain/cancelAutonomousLoop', { sessionId: controller.store.state.sessionId });
	if (isSharedTurnActive(controller)) {
		controller.messenger.post('knox/cancelChatTurn', { sessionId: controller.store.state.sessionId });
	}
	finishTurn(controller);
	void controller.saveCurrentSession({ generateTitle: false });
}

/** Allows a waiting permission card (shared turn or /autonomous). */
export async function approveTool(controller: KnoxGuiController, id: string, always?: boolean): Promise<void> {
	const call = controller.findTool(id);
	if (!call || call.status === 'calling' || knoxGuiToolIsSettled(call)) {
		return;
	}
	if (always && !controller.store.state.sessionToolAllowlist.includes(call.name)) {
		controller.store.patch({ sessionToolAllowlist: [...controller.store.state.sessionToolAllowlist, call.name] });
		if (isSharedTurnActive(controller)) {
			const state = controller.store.state;
			void controller.messenger.request('knox/updateTurnPermissions', {
				sessionId: state.sessionId,
				sessionAllowlist: state.sessionToolAllowlist,
			}).then(undefined, () => undefined);
		}
	}
	if (isAutonomousRunning(controller) || isSharedTurnActive(controller)) {
		resolveAutonomousTool(controller, id, true, always);
		return;
	}
	// Only the shared loop and /autonomous run tools. A card left over from a closed turn cannot run any more.
	controller.patchTool(id, { status: 'canceled' });
}

export async function maybeContinueTurn(controller: KnoxGuiController): Promise<void> {
	if (!controller.turnAborted && knoxGuiShouldContinueTurn(controller.store.state.history)) {
		await controller.continueAfterTool();
	}
}

export async function continueAfterTool(controller: KnoxGuiController): Promise<void> {
	if (controller.turnAborted) {
		return;
	}
	try {
		controller.finishThinking();
		controller.store.patch({ toolLoopSteps: controller.store.state.toolLoopSteps + 1 });
		controller.store.setStreaming(true);
		controller.store.appendHistory({ id: generateUuid(), role: 'assistant', content: '', createdAt: new Date().toISOString() });
		await runRound(controller);
	} finally {
		void controller.refreshGitDiff(true);
		if (
			!controller.turnActive &&
			!isSharedTurnActive(controller) &&
			!isAutonomousRunning(controller)
		) {
			drainMessageQueue(controller);
		}
	}
}

/** `gatherContext.ts` + `resolveInput.ts`: @ mentions, default providers, then the open file unless already present. */
export async function gatherContext(controller: KnoxGuiController, doc: ReturnType<typeof inputDocFromPlainText>, fullInput: string, noContext: boolean): Promise<{ items: IKnoxGuiContextItem[] }> {
	const selectedModelTitle = controller.store.state.modelTitle;
	const selectedCode = controller.store.state.codeToEdit;
	const items: IKnoxGuiContextItem[] = [];
	const uris = new Set<string>();
	const fetchItems = async (name: string, query: string, input: string, code: unknown): Promise<Array<Record<string, unknown>>> => {
		try {
			const result = await controller.messenger.request<unknown>('context/getContextItems', { name, query, fullInput: input, selectedCode: code, selectedModelTitle });
			return asArray(result).map(asRecord).filter((rec): rec is Record<string, unknown> => Boolean(rec && rec.content));
		} catch {
			return [];
		}
	};
	const add = (rec: Record<string, unknown>, provider: string, front = false) => {
		const uriRec = asRecord(rec.uri);
		const uri = uriRec?.value;
		if (typeof uri === 'string') {
			uris.add(uri);
		}
		const item = contextItemFromRaw(rec, provider)!;
		if (front) {
			items.unshift(item);
		} else {
			items.push(item);
		}
	};
	for (const mention of extractMentionsFromDoc(doc)) {
		const provider = mentionContextProviderName(mention);
		for (const rec of await fetchItems(provider, mention.query ?? '', fullInput, selectedCode)) {
			add(rec, provider);
		}
	}
	for (const name of controller.store.state.defaultContext.filter(item => item !== 'activeFile' && item !== 'currentFile')) {
		for (const rec of await fetchItems(name, '', fullInput, selectedCode)) {
			add(rec, name);
		}
	}
	if (!noContext) {
		const [current] = await fetchItems('currentFile', 'non-mention-usage', '', []);
		const uri = current ? asRecord(current.uri)?.value : undefined;
		if (current && !(typeof uri === 'string' && uris.has(uri))) {
			add(current, 'file', true);
		}
	}
	if (controller.store.state.mode !== 'edit' && fullInput.trim()) {
		try {
			const auto = await withTimeout(controller.messenger.request<unknown>('context/getAutoContext', {
				message: fullInput,
				existingContextPaths: [...uris],
				...(typeof selectedModelTitle === 'string' && selectedModelTitle ? { modelName: selectedModelTitle } : {}),
			}), AUTO_CONTEXT_TIMEOUT_MS);
			for (const rec of asArray(auto).map(asRecord).filter((row): row is Record<string, unknown> => Boolean(row && row.content))) {
				const uri = asRecord(rec.uri)?.value;
				if (typeof uri === 'string' && uris.has(uri)) {
					continue;
				}
				add(rec, 'auto');
			}
		} catch {
			// auto-context must not block submit
		}
	}
	for (const item of controller.store.state.contextItems) {
		items.push({ ...item });
	}
	void updateFileSymbols(controller, [
		...items.map(item => item.uri ?? ''),
		...selectedCode.map(code => code.filepath),
	]);
	return { items };
}

/** `updateFileSymbolsFromFiles`: symbols for the given file uris overwrite earlier ones. */
export async function updateFileSymbols(controller: KnoxGuiController, uris: string[]): Promise<void> {
	const unique = [...new Set(uris.filter(Boolean))];
	if (!unique.length) {
		return;
	}
	try {
		const result = await controller.messenger.request<unknown>('context/getSymbolsForFiles', { uris: unique });
		const symbols = knoxGuiParseSymbolMap(result);
		if (Object.keys(symbols).length) {
			controller.store.patch({ fileSymbols: { ...controller.store.state.fileSymbols, ...symbols } });
		}
	} catch {
		// symbols must not break the chat
	}
}

/** `updateFileSymbolsFromHistory`: only files that have no symbols yet. */
export function updateFileSymbolsFromHistory(controller: KnoxGuiController): Promise<void> {
	return updateFileSymbols(controller, knoxGuiMissingSymbolUris(controller.store.state.history, controller.store.state.fileSymbols));
}

export function patchLastThinking(controller: KnoxGuiController, thinking: string, meta?: IKnoxGuiThinkingMeta): void {
	const history = controller.store.state.history.slice();
	const now = Date.now();
	for (let i = history.length - 1; i >= 0; i--) {
		if (history[i].role === 'assistant') {
			const active = meta?.active ?? true;
			history[i] = {
				...history[i],
				thinking,
				thinkingActive: active,
				thinkingStartAt: history[i].thinkingStartAt ?? now,
				thinkingEndAt: active ? undefined : history[i].thinkingEndAt ?? now,
				...(meta?.redactedThinking ? { redactedThinking: meta.redactedThinking } : {}),
				...(meta?.thinkingSignature ? { thinkingSignature: meta.thinkingSignature } : {}),
			};
			const patch: Partial<IKnoxGuiState> = { history };
			if (active && !controller.turnAborted && !controller.store.state.isStreaming) {
				patch.isStreaming = true;
			}
			controller.store.patch(patch);
			return;
		}
	}
}

export function finishThinking(controller: KnoxGuiController): void {
	const history = controller.store.state.history.map(item => item.thinkingActive
		? { ...item, thinkingActive: false, thinkingEndAt: item.thinkingEndAt ?? Date.now() }
		: item);
	controller.store.patch({ history });
}

export function patchHistoryItem(controller: KnoxGuiController, id: string, patch: Partial<IKnoxGuiHistoryItem>): void {
	controller.store.patch({
		history: controller.store.state.history.map(item => item.id === id ? { ...item, ...patch } : item),
	});
}

export function deleteMessage(controller: KnoxGuiController, index: number): void {
	controller.store.patch({ history: controller.store.state.history.filter((_, i) => i !== index) });
}

export function continueGeneration(controller: KnoxGuiController): void {
	void controller.submit(knoxGuiT(controller.store.state.language, 'continueFromWhereYouLeftOff'));
}

export function clearStreamError(controller: KnoxGuiController): void {
	controller.store.patch({ streamError: undefined });
}

export function acceptAllApplies(controller: KnoxGuiController): void { // KN-377 Chat.tsx AcceptRejectAllButtons
	for (const apply of pendingApplyStates(controller.store.state.applyStates)) {
		controller.messenger.post('acceptDiff', { streamId: apply.streamId, filepath: apply.filepath });
	}
	if (controller.store.state.mode === 'edit') {
		void controller.exitEditMode();
	}
}

export function rejectAllApplies(controller: KnoxGuiController): void { // KN-377
	for (const apply of pendingApplyStates(controller.store.state.applyStates)) {
		controller.messenger.post('rejectDiff', { streamId: apply.streamId, filepath: apply.filepath });
	}
}

export function copyText(controller: KnoxGuiController, text: string): void {
	void navigator.clipboard?.writeText(text).catch(() => undefined);
	controller.messenger.post('copyText', { text });
}

export async function injectMemoryContext(controller: KnoxGuiController, userText: string, timeoutMs = MEMORY_BUILD_TIMEOUT_MS): Promise<string | undefined> {
	try {
		const result = await withTimeout(controller.messenger.request<Record<string, unknown>>('memory/buildContext', {
			message: userText || '',
			sessionId: controller.store.state.sessionId,
			goal: knoxGuiMemoryGoal(userText, collectLatestTaskPlanSnapshot(controller.store.state.history)?.plan.title),
		}), timeoutMs);
		if (!result) {
			controller.store.patch({
				injectedMemories: [{
					id: null,
					kind: 'timeout',
					title: knoxGuiT(controller.store.state.language, 'memoryInjectUnavailable'),
					reason: knoxGuiT(controller.store.state.language, 'memoryContextTimeoutReason'),
				}],
			});
			return undefined;
		}
		const rec = asRecord(result) ?? {};
		const items = parseInjectedMemories(rec.items);
		if (items.length !== controller.store.state.injectedMemories.length) {
			void controller.loadMemoryMode();
		}
		const context = rec.context ? String(rec.context) : '';
		const memoryLastInject = items.filter(item => item.kind !== 'timeout' && item.kind !== 'goal');
		if (context || items.length) {
			controller.store.patch({ injectedMemories: items, memoryLastInject });
			return context || undefined;
		}
		controller.store.patch({ injectedMemories: [], memoryLastInject: [] });
	} catch {
		controller.store.patch({
			injectedMemories: [{
				id: null,
				kind: 'timeout',
				title: knoxGuiT(controller.store.state.language, 'memoryInjectUnavailable'),
				reason: knoxGuiT(controller.store.state.language, 'memoryContextTimeoutReason'),
			}],
		});
	}
	return undefined;
}

export function takeRestoreNotice(controller: KnoxGuiController): string | undefined {
	const notice = controller.store.state.restoreNotice;
	if (!notice || notice.sessionId !== controller.store.state.sessionId) {
		return undefined;
	}
	controller.store.patch({ restoreNotice: undefined });
	return notice.content;
}

/** `StepContainerPreToolbar.tsx` shortcut: apply the next code block with that block's stream id. */
export function applyCodeFromChat(controller: KnoxGuiController): void {
	const state = controller.store.state;
	const next = nextCodeBlockToApply(state.history, state.applyStates);
	if (next && state.modelTitle) {
		controller.messenger.post('applyToFile', { streamId: next.streamId, filepath: next.fence.filepath, text: next.fence.code, curSelectedModelTitle: state.modelTitle });
	}
}
