/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { runWithFakedTimers } from '../../../../base/test/common/timeTravelScheduler.js';
import { IModelService } from '../../../../editor/common/services/model.js';
import assert from 'assert';
import { timeout } from '../../../../base/common/async.js';
import { Emitter } from '../../../../base/common/event.js';
import { mock } from '../../../../base/test/common/mock.js';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';
import { renderMarkdown } from '../../../../base/browser/markdownRenderer.js';
import { IMarkdownString } from '../../../../base/common/htmlContent.js';
import { ILanguageService } from '../../../../editor/common/languages/language.js';
import { IHoverService } from '../../../../platform/hover/browser/hover.js';
import { IMarkdownRendererService } from '../../../../platform/markdown/browser/markdownRenderer.js';
import { IOpenerService } from '../../../../platform/opener/common/opener.js';
import { ICommandService } from '../../../../platform/commands/common/commands.js';
import { InMemoryStorageService, StorageScope, StorageTarget } from '../../../../platform/storage/common/storage.js';
import { DEFAULT_REASONING_EFFORT_ALLOWED, knoxGuiResetModelCatalogForTests, knoxGuiSeedModelCatalog } from '../common/knoxGuiCapabilities.js';
import { KNOX_OPEN_SETTINGS_COMMAND_ID } from '../common/knoxGuiChrome.js';
import { formatModelPricingPerMillion } from '../common/knoxGuiOverlays.js';
import { IKnoxGuiMessage, KNOX_GUI_HEARTBEAT_MS, KnoxGuiRoute } from '../common/knoxGuiProtocol.js';
import { DEFAULT_MENTION_PROVIDER_TITLES, inputDocFromPlainText, SLASH_BUILTINS } from '../common/knoxGuiInput.js';
import { DEFAULT_PERMISSION_MODE, IKnoxGuiModel } from '../common/knoxGuiState.js';
import { IKnoxService } from '../common/knoxService.js';
import { DRAFT_SESSION_KEY, TABS_KEY, UI_STATE_KEY, WORKSPACE_PERMISSION_KEY } from './gui/controller/persistence.js';
import { KnoxGuiController } from './knoxGuiController.js';
import { KnoxGuiMessenger } from './knoxGuiMessenger.js';
import { KnoxGuiStore } from './knoxGuiStore.js';
import { KnoxGuiWidget } from './gui/knoxGuiWidget.js';
import { finishTurn } from './gui/controller/stream.js';

suite('Knox native GUI controller (GP-084)', () => {
	const disposables = ensureNoDisposablesAreLeakedInTestSuite();

	function createHarness(options?: { listModels?: unknown; replies?: Record<string, unknown>; respond?: (message: IKnoxGuiMessage) => { content: unknown; chunks?: unknown[] } | { error: string } | undefined; lock?: KnoxGuiRoute; storage?: InMemoryStorageService; activeChatSessionId?: string; silent?: string[]; bus?: Emitter<IKnoxGuiMessage> }): { controller: KnoxGuiController; store: KnoxGuiStore; posted: IKnoxGuiMessage[]; notified: IKnoxGuiMessage[]; openChatCalls: number; commands: string[] } {
		knoxGuiResetModelCatalogForTests();
		const incoming = options?.bus ?? disposables.add(new Emitter<IKnoxGuiMessage>());
		const posted: IKnoxGuiMessage[] = [];
		const notified: IKnoxGuiMessage[] = [];
		let openChatCalls = 0;
		const knoxService = new class extends mock<IKnoxService>() {
			override onDidReceiveGuiMessage = incoming.event;
			override activeChatSessionId = options?.activeChatSessionId ?? null;
			override async openChat(): Promise<void> {
				openChatCalls += 1;
			}
			override notifyGuiMessage(message: IKnoxGuiMessage): void {
				notified.push(message);
				incoming.fire(message);
			}
			override async guiPost(message: IKnoxGuiMessage): Promise<void> {
				posted.push(message);
				if (options?.bus && message.messageType === 'setActiveChatSession') {
					const raw = message.data && typeof message.data === 'object' ? (message.data as { sessionId?: unknown }).sessionId : undefined;
					const next = typeof raw === 'string' && raw ? raw : null;
					this.activeChatSessionId = next;
					incoming.fire({ messageType: 'activeChatSessionChanged', messageId: `${message.messageId}-active`, data: { sessionId: next } });
				}
				if (options?.silent?.includes(message.messageType)) {
					return; // host-reply types: the real host does not echo them back into the GUI
				}
				const custom = options?.respond?.(message);
				if (custom) {
					for (const chunk of 'chunks' in custom ? custom.chunks ?? [] : []) {
						incoming.fire({ messageType: message.messageType, messageId: message.messageId, data: { done: false, status: 'success', content: [chunk] } });
					}
					incoming.fire({
						messageType: message.messageType,
						messageId: message.messageId,
						data: 'error' in custom ? { done: true, status: 'error', error: custom.error } : { done: true, status: 'success', content: custom.content },
					});
					return;
				}
				if (options?.listModels !== undefined && message.messageType === 'knoxchat/listModels') {
					incoming.fire({
						messageType: message.messageType,
						messageId: message.messageId,
						data: { done: true, status: 'success', content: options.listModels },
					});
					return;
				}
				if (options?.replies && Object.prototype.hasOwnProperty.call(options.replies, message.messageType)) {
					incoming.fire({
						messageType: message.messageType,
						messageId: message.messageId,
						data: { done: true, status: 'success', content: options.replies[message.messageType] },
					});
					return;
				}
				incoming.fire({
					messageType: message.messageType,
					messageId: message.messageId,
					data: { done: true, status: 'error', error: 'unhandled' },
				});
			}
		};
		const store = disposables.add(new KnoxGuiStore());
		if (options?.lock) {
			store.lockView(options.lock);
		}
		const messenger = disposables.add(new KnoxGuiMessenger(knoxService));
		const storage = options?.storage ?? disposables.add(new InMemoryStorageService());
		const commands: string[] = [];
		const commandService = new class extends mock<ICommandService>() {
			override executeCommand(commandId: string): Promise<undefined> {
				commands.push(commandId);
				return Promise.resolve(undefined);
			}
		};
		const controller = disposables.add(new KnoxGuiController(store, messenger, storage, commandService));
		return { controller, store, posted, notified, commands, get openChatCalls(): number { return openChatCalls; } };
	}

	const visionModel: IKnoxGuiModel = {
		title: 'GPT-4o',
		provider: 'knoxchat',
		model: 'openai/gpt-4o',
		capabilities: { uploadImage: true },
		supportedParameters: ['reasoning_effort'],
	};

	test('applyConfig sets imagesSupported from uploadImage and reasoning levels', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		controller.applyConfig({
			config: {
				models: [visionModel],
				selectedModelTitle: 'GPT-4o',
			},
		});
		assert.strictEqual(store.state.imagesSupported, true);
		assert.deepStrictEqual(store.state.reasoningEfforts, [...DEFAULT_REASONING_EFFORT_ALLOWED]);
		assert.strictEqual(store.state.webSearchSupported, false);
		assert.strictEqual(store.state.toolsSupported, true);
		assert.strictEqual(store.state.mode, 'agent');
		assert.strictEqual(store.state.showChatScrollbar, false);
	});

	test('applyConfig keeps the chat scrollbar off unless ui.showChatScrollbar is true', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		controller.applyConfig({ config: {} });
		assert.strictEqual(store.state.showChatScrollbar, false);
		controller.applyConfig({ config: { ui: { showChatScrollbar: true } } });
		assert.strictEqual(store.state.showChatScrollbar, true);
		controller.applyConfig({ config: { ui: { showChatScrollbar: false } } });
		assert.strictEqual(store.state.showChatScrollbar, false);
	});

	test('selectModel updates imagesSupported from uploadImage', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		store.patch({
			models: [visionModel, { title: 'Local', provider: 'ollama', model: 'llama3' }],
			modelsByRole: {
				chat: [visionModel, { title: 'Local', provider: 'ollama', model: 'llama3' }],
				edit: [],
				apply: [],
				viewRead: [],
				realTimeSearch: [],
			},
			modelTitle: 'Local',
			imagesSupported: false,
		});
		controller.selectModel('chat', 'GPT-4o');
		assert.strictEqual(store.state.imagesSupported, true);
		controller.selectModel('chat', 'Local');
		assert.strictEqual(store.state.imagesSupported, false);
	});

	test('heartbeat posts immediately, on an interval, and on focus/visibility', async () => {
		const { controller, posted } = createHarness();
		await timeout(0);
		const before = posted.filter(message => message.messageType === 'knox/heartbeat').length;
		controller.startHeartbeat();
		const immediate = posted.filter(message => message.messageType === 'knox/heartbeat');
		assert.ok(immediate.length > before);
		assert.strictEqual(typeof (immediate[immediate.length - 1]?.data as { t?: number }).t, 'number');
		assert.ok(controller.heartbeatTimer);
		assert.strictEqual(KNOX_GUI_HEARTBEAT_MS, 5000);
		window.dispatchEvent(new Event('focus'));
		const afterFocus = posted.filter(message => message.messageType === 'knox/heartbeat').length;
		assert.ok(afterFocus > immediate.length);
		document.dispatchEvent(new Event('visibilitychange'));
		const afterVisible = posted.filter(message => message.messageType === 'knox/heartbeat').length;
		if (document.visibilityState === 'visible') {
			assert.ok(afterVisible > afterFocus);
		}
	});

	test('checkpointRestored stores the restore notice and reloads the session', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({ sessionId: 's1' });
		await controller.handleInbound('checkpointRestored', {
			sessionId: 's1',
			checkpointId: 'cp-1',
			description: 'before edit',
			restoredFiles: ['a.ts'],
			memoryRewound: false,
		}, 'msg-1');
		assert.strictEqual(store.state.restoreNotice?.sessionId, 's1');
		assert.ok(store.state.restoreNotice?.content.includes('cp-1'));
		assert.ok(store.state.restoreNotice?.content.includes('a.ts'));
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'history/load'));
	});

	test('deleteModel posts config/deleteModel', async () => {
		const { controller, posted } = createHarness();
		await timeout(0);
		controller.deleteModel('GPT-4o');
		const message = posted.find(entry => entry.messageType === 'config/deleteModel');
		assert.ok(message);
		assert.deepStrictEqual(message.data, { title: 'GPT-4o' });
	});

	test('Shift+Tab cycles permission mode from the composer', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		assert.strictEqual(store.state.permissionMode, DEFAULT_PERMISSION_MODE);
		const parent = document.createElement('div');
		document.body.appendChild(parent);
		disposables.add({ dispose: () => parent.remove() });
		const hoverService = new class extends mock<IHoverService>() {
			override setupDelayedHover() {
				return { dispose() { } };
			}
		};
		const openerService = new class extends mock<IOpenerService>() {
			override async open(): Promise<boolean> {
				return true;
			}
		};
		const languageService = new class extends mock<ILanguageService>() {
			override getLanguageIdByLanguageName(): string | null {
				return null;
			}
			override isRegisteredLanguageId(): boolean {
				return false;
			}
			override requestBasicLanguageFeatures(): void { }
			override guessLanguageIdByFilepathOrFirstLine(): string | null {
				return null;
			}
		};
		const markdownRendererService = new class extends mock<IMarkdownRendererService>() {
			override render(markdown: IMarkdownString, options?: import('../../../../base/browser/markdownRenderer.js').MarkdownRenderOptions, target?: HTMLElement) {
				return renderMarkdown(markdown, options, target);
			}
			override setDefaultCodeBlockRenderer(): void { }
		};
		const widget = disposables.add(new KnoxGuiWidget(parent, controller, openerService, hoverService, languageService, { getModel: () => null } as unknown as IModelService, markdownRendererService));
		const editor = widget.root.querySelector('[data-testid="knox-gui-input"]') as HTMLElement | null;
		assert.ok(editor);
		editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }));
		// Default is Auto (YOLO). Shift+Tab moves to Edits, then back to Auto.
		assert.strictEqual(store.state.permissionMode, 'acceptEdits');
		store.cyclePermissionMode();
		assert.strictEqual(store.state.permissionMode, 'fullAuto');
		store.cyclePermissionMode();
		assert.strictEqual(store.state.permissionMode, 'acceptEdits');
	});

	test('Core sessionPermission Edits is not a saved workspace mode', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const freshReplies = {
			'config/getSerializedProfileInfo': {
				config: {
					experimental: {
						sessionPermission: { mode: 'acceptEdits', reason: 'setting' },
					},
				},
			},
			getWorkspaceDirs: ['file:///clone'],
			'history/list': [],
		};
		const first = createHarness({ replies: freshReplies, storage });
		await timeout(0);
		assert.strictEqual(first.store.state.permissionMode, 'acceptEdits');
		assert.strictEqual(first.store.state.permissionDefaultReason, 'setting');
		assert.strictEqual(first.controller.workspacePermissionSaved, false);
		assert.strictEqual(storage.get(WORKSPACE_PERMISSION_KEY, StorageScope.WORKSPACE), undefined);

		first.controller.applyConfig({
			config: {
				experimental: {
					sessionPermission: { mode: 'fullAuto', reason: 'default' },
				},
			},
		});
		assert.strictEqual(first.store.state.permissionMode, 'acceptEdits', 'config reload must not re-flip this window');

		first.controller.setPermissionMode('fullAuto');
		assert.strictEqual(first.controller.workspacePermissionSaved, true);
		assert.strictEqual(storage.get(WORKSPACE_PERMISSION_KEY, StorageScope.WORKSPACE), 'fullAuto');

		const second = createHarness({ replies: freshReplies, storage });
		await timeout(0);
		assert.strictEqual(second.store.state.permissionMode, 'fullAuto');
		assert.strictEqual(second.store.state.permissionDefaultReason, 'saved');
	});

	test('second window without a user toggle re-applies Core Auto', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const first = createHarness({
			replies: {
				'config/getSerializedProfileInfo': {
					config: {
						experimental: {
							sessionPermission: { mode: 'acceptEdits', reason: 'setting' },
						},
					},
				},
				getWorkspaceDirs: ['file:///clone'],
				'history/list': [],
			},
			storage,
		});
		await timeout(0);
		assert.strictEqual(first.store.state.permissionMode, 'acceptEdits');
		assert.strictEqual(storage.get(WORKSPACE_PERMISSION_KEY, StorageScope.WORKSPACE), undefined);

		const second = createHarness({
			replies: {
				'config/getSerializedProfileInfo': {
					config: {
						experimental: {
							sessionPermission: { mode: 'fullAuto', reason: 'default' },
						},
					},
				},
				getWorkspaceDirs: ['file:///clone'],
				'history/list': [],
			},
			storage,
		});
		await timeout(0);
		assert.strictEqual(second.store.state.permissionMode, 'fullAuto');
		assert.strictEqual(second.store.state.permissionDefaultReason, 'default');
		assert.strictEqual(second.controller.workspacePermissionSaved, false);
	});

	test('openAddModel opens Settings Models and remembers the last provider tab', async () => {
		const { controller, store, posted, commands } = createHarness();
		await timeout(0);
		controller.openAddModel('edit');
		assert.strictEqual(store.state.settingsTab, 'models');
		assert.strictEqual(store.state.addModelRole, 'chat');
		assert.strictEqual(store.state.addModelModalProvider, 'knoxchat');
		assert.strictEqual(store.state.addModelBulk, true);
		assert.strictEqual(store.state.route, KnoxGuiRoute.Chat);
		assert.ok(commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
		assert.ok(posted.some(message => message.messageType === 'config/refreshProfiles'));
		store.patch({ addModelModalProvider: 'openrouter' });
		controller.closeAddModelModal();
		assert.strictEqual(store.state.addModelRole, undefined);
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		controller.openAddModel();
		assert.strictEqual(store.state.settingsTab, 'models');
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		assert.strictEqual(store.state.addModelRole, 'chat');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Chat);
		controller.openAddModel('chat', { bulk: true });
		assert.strictEqual(store.state.addModelBulk, true);
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
	});

	test('openAddModel restores the persisted provider tab after reload', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		storage.store(UI_STATE_KEY, JSON.stringify({ addModelModalProvider: 'openrouter' }), StorageScope.PROFILE, StorageTarget.USER);
		const { controller, store, commands } = createHarness({ storage });
		await timeout(0);
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		controller.openAddModel();
		assert.strictEqual(store.state.settingsTab, 'models');
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		assert.ok(commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
	});

	test('History editor lists sessions, opens chat, and ignores chat inbound', async () => {
		const harness = createHarness({
			lock: KnoxGuiRoute.History,
			activeChatSessionId: 'chat-live',
			replies: {
				'config/getSerializedProfileInfo': { config: {} },
				getWorkspaceDirs: ['/tmp/demo'],
				'history/list': [{ sessionId: 'sess-1', title: 'Old chat', dateCreated: '1' }],
				'history/load': { sessionId: 'sess-1', title: 'Old chat', history: [{ role: 'user', content: 'hi' }] },
			},
		});
		const { controller, store, posted, notified } = harness;
		await timeout(0);
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		assert.strictEqual(store.state.lockedRoute, KnoxGuiRoute.History);
		assert.strictEqual(store.state.sessionId, 'chat-live');
		assert.deepStrictEqual(store.state.historySessions.map(session => session.id), ['sess-1']);
		assert.ok(posted.some(message => message.messageType === 'history/list'));
		assert.ok(!posted.some(message => message.messageType === 'history/load' || message.messageType === 'setActiveChatSession'));

		posted.length = 0;
		await controller.openHistorySession('sess-1');
		assert.strictEqual(harness.openChatCalls, 1);
		assert.ok(notified.some(message => message.messageType === 'focusKnoxSessionId' && (message.data as { sessionId?: string }).sessionId === 'sess-1'));
		assert.ok(!posted.some(message => message.messageType === 'history/load'));
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		assert.strictEqual(store.state.sessionId, 'sess-1');
		assert.deepStrictEqual(store.state.history, []);

		await controller.handleInbound('newSession', undefined, 'ns-hist');
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		store.patch({ route: KnoxGuiRoute.Chat, sessionId: 'stolen' });
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		store.navigate('/');
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
	});

	test('History editor picks up a new chat save while it stays open', async () => {
		const bus = disposables.add(new Emitter<IKnoxGuiMessage>());
		const yesterday = { sessionId: 'yesterday', title: 'Use rust to create a snake game', dateCreated: '2026-11-01' };
		const chat = createHarness({
			bus,
			replies: {
				'config/getSerializedProfileInfo': { config: {} },
				'history/save': {},
				getWorkspaceDirs: ['/tmp/demo'],
				'history/list': [yesterday],
			},
		});
		const history = createHarness({
			bus,
			lock: KnoxGuiRoute.History,
			activeChatSessionId: 'yesterday',
			replies: {
				'config/getSerializedProfileInfo': { config: {} },
				getWorkspaceDirs: ['/tmp/demo'],
				'history/list': [yesterday],
			},
		});
		await timeout(0);
		assert.deepStrictEqual(history.store.state.historySessions.map(session => session.id), ['yesterday']);

		chat.store.patch({
			sessionId: 'howdy',
			sessionTitle: '',
			history: [
				{ id: 'u', role: 'user', content: 'howdy' },
				{ id: 'a', role: 'assistant', content: 'Howworldy!' },
			],
		});
		chat.controller.workspaceDirectory = '/tmp/demo';
		chat.controller.syncActiveSession();
		await chat.controller.saveCurrentSession({ generateTitle: false });
		await timeout(0);

		assert.ok(history.store.state.historySessions.some(session => session.id === 'howdy'), 'the new turn is in the already-open History list');
		assert.strictEqual(history.store.state.historySessions.find(session => session.id === 'howdy')?.title, 'howdy');
		assert.strictEqual(history.store.state.sessionId, 'howdy');
		assert.ok(chat.notified.some(message => message.messageType === 'historySessionsUpdated'));
	});

	test('History editor rename and delete update the chat store; delete of current chat does not save it back', async () => {
		const bus = disposables.add(new Emitter<IKnoxGuiMessage>());
		const sessions = [
			{ sessionId: 'a', title: 'Alpha', dateCreated: '1' },
			{ sessionId: 'b', title: 'Beta', dateCreated: '2' },
		];
		const chat = createHarness({
			bus,
			replies: {
				'config/getSerializedProfileInfo': { config: {} },
				'history/save': {},
				'history/load': { sessionId: 'b', title: 'Beta', history: [{ role: 'user', content: 'keep' }] },
				getWorkspaceDirs: ['/tmp/demo'],
				'history/list': sessions,
			},
		});
		const history = createHarness({
			bus,
			lock: KnoxGuiRoute.History,
			activeChatSessionId: 'a',
			replies: {
				'config/getSerializedProfileInfo': { config: {} },
				getWorkspaceDirs: ['/tmp/demo'],
				'history/list': sessions,
				'history/load': { sessionId: 'b', title: 'Beta', history: [] },
				'history/save': {},
			},
		});
		await timeout(0);
		chat.store.patch({
			sessionId: 'a',
			sessionTitle: 'Alpha',
			history: [{ id: 'u', role: 'user', content: 'doomed' }],
			historySessions: [
				{ id: 'a', title: 'Alpha', date: '1' },
				{ id: 'b', title: 'Beta', date: '2' },
			],
		});
		history.store.patch({
			sessionId: 'a',
			historySessions: [
				{ id: 'a', title: 'Alpha', date: '1' },
				{ id: 'b', title: 'Beta', date: '2' },
			],
		});

		await history.controller.renameSession('b', 'Beta notes');
		await timeout(0);
		assert.strictEqual(chat.store.state.historySessions.find(session => session.id === 'b')?.title, 'Beta notes');
		assert.strictEqual(chat.store.state.sessionTitle, 'Alpha');

		const savesBeforeDelete = chat.posted.filter(message => message.messageType === 'history/save').length;
		await history.controller.deleteSessions(['a']);
		await timeout(0);
		assert.deepStrictEqual(history.store.state.historySessions.map(session => session.id), ['b']);
		assert.deepStrictEqual(chat.store.state.historySessions.map(session => session.id), ['b']);
		assert.ok(chat.posted.filter(message => message.messageType === 'history/save').length === savesBeforeDelete, 'deleting the current chat must not save it back');
		assert.notStrictEqual(chat.store.state.sessionId, 'a');
		assert.deepStrictEqual(chat.store.state.history, []);
	});

	test('History pins follow profile storage across chat and the History editor', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const history = createHarness({ storage, lock: KnoxGuiRoute.History });
		await timeout(0);
		chat.controller.togglePinnedSession('sess-1');
		assert.deepStrictEqual(history.store.state.pinnedSessionIds, ['sess-1']);
		history.controller.togglePinnedSession('sess-1');
		assert.deepStrictEqual(chat.store.state.pinnedSessionIds, []);
	});

	test('navigating to /history re-lists workspace sessions like the original overlay', async () => {
		let listed = [{ sessionId: 'old', title: 'Old', dateCreated: '1' }];
		const { controller, store } = createHarness({
			respond: message => {
				if (message.messageType === 'history/list') {
					return { content: listed };
				}
				return undefined;
			},
		});
		await timeout(0);
		listed = [{ sessionId: 'new', title: 'howdy', dateCreated: '2' }, { sessionId: 'old', title: 'Old', dateCreated: '1' }];
		await controller.onNavigated('/history');
		assert.deepStrictEqual(store.state.historySessions.map(session => session.id), ['new', 'old']);
		listed = [{ sessionId: 'later', title: 'Later', dateCreated: '3' }];
		controller.setOverlay('history');
		await timeout(0);
		assert.strictEqual(store.state.overlay, 'history');
		assert.deepStrictEqual(store.state.historySessions.map(session => session.id), ['later']);
	});

	test('Memory and Checkpoint Graph editors stay on their route and ignore chat inbound', async () => {
		const { controller, store, posted } = createHarness({
			lock: KnoxGuiRoute.Memory,
			replies: {
				'history/list': [{ id: 'sess-1', title: 'Old chat' }],
				'history/load': { sessionId: 'sess-1', title: 'Old chat', history: [{ role: 'user', content: 'hi' }] },
			},
		});
		await timeout(0);
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		assert.strictEqual(store.state.lockedRoute, KnoxGuiRoute.Memory);
		assert.ok(!posted.some(message => message.messageType === 'history/list' || message.messageType === 'history/load' || message.messageType === 'setActiveChatSession'));
		await controller.handleInbound('newSession', undefined, 'ns-1');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		store.patch({ route: KnoxGuiRoute.Chat, sessionId: 'stolen' });
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		store.navigate('/');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		await controller.handleInbound('activeChatSessionChanged', { sessionId: 'other' }, 'ac-1');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		assert.notStrictEqual(store.state.sessionId, 'other');
	});

	test('Settings editor stays on config and ignores chat inbound', async () => {
		const { controller, store } = createHarness({
			lock: KnoxGuiRoute.Config,
			replies: {
				'history/list': [{ id: 'sess-1', title: 'Old chat' }],
				'history/load': { sessionId: 'sess-1', title: 'Old chat', history: [{ role: 'user', content: 'hi' }] },
			},
		});
		await timeout(0);
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		assert.strictEqual(store.state.lockedRoute, KnoxGuiRoute.Config);
		await controller.handleInbound('newSession', undefined, 'ns-settings');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		store.patch({ route: KnoxGuiRoute.Chat, overlay: 'settings' });
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		assert.strictEqual(store.state.overlay, null);
		store.navigate('/');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		await controller.handleInbound('activeChatSessionChanged', { sessionId: 'other' }, 'ac-settings');
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		assert.notStrictEqual(store.state.sessionId, 'other');
	});

	test('Checkpoint Graph editor lists "This session" checkpoints for the mirrored chat session', async () => {
		const { controller, store, posted } = createHarness({
			lock: KnoxGuiRoute.CheckpointGraph,
			activeChatSessionId: 'chat-1',
			replies: { listCheckpoints: { checkpoints: [], total: 0 } },
		});
		await timeout(0);
		assert.strictEqual(store.state.checkpointChatSessionId, 'chat-1');
		store.patch({ checkpointView: 'checkpoints' });
		await controller.loadCheckpointList();
		const lastList = () => posted.filter(message => message.messageType === 'listCheckpoints').at(-1)?.data as { sessionId?: string; thisSessionOnly?: boolean } | undefined;
		assert.deepStrictEqual({ sessionId: lastList()?.sessionId, thisSessionOnly: lastList()?.thisSessionOnly }, { sessionId: 'chat-1', thisSessionOnly: true });

		const sessionBefore = store.state.sessionId;
		await controller.handleInbound('activeChatSessionChanged', { sessionId: 'chat-2' }, 'ac-2');
		await timeout(0);
		assert.strictEqual(store.state.checkpointChatSessionId, 'chat-2');
		assert.strictEqual(lastList()?.sessionId, 'chat-2');
		assert.strictEqual(store.state.sessionId, sessionBefore, 'the editor does not load the chat session');
		assert.strictEqual(store.state.route, KnoxGuiRoute.CheckpointGraph);
		assert.ok(!posted.some(message => message.messageType === 'history/load'));

		await controller.handleInbound('activeChatSessionChanged', { sessionId: null }, 'ac-3');
		await timeout(0);
		assert.strictEqual(lastList()?.sessionId, undefined, 'no chat session lists every checkpoint, like the reference');
	});

	test('Memory and Checkpoint Graph editors follow a language switch made in another view', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const memory = createHarness({ storage, lock: KnoxGuiRoute.Memory });
		const checkpoints = createHarness({ storage, lock: KnoxGuiRoute.CheckpointGraph });
		const history = createHarness({ storage, lock: KnoxGuiRoute.History });
		const settings = createHarness({ storage, lock: KnoxGuiRoute.Config });
		await timeout(0);
		await chat.controller.setLanguage('zh');
		assert.strictEqual(memory.store.state.language, 'zh');
		assert.strictEqual(checkpoints.store.state.language, 'zh');
		assert.strictEqual(history.store.state.language, 'zh');
		assert.strictEqual(settings.store.state.language, 'zh');
		await checkpoints.controller.setLanguage('en');
		assert.strictEqual(chat.store.state.language, 'en');
		assert.strictEqual(memory.store.state.language, 'en');
		assert.strictEqual(history.store.state.language, 'en');
		assert.strictEqual(settings.store.state.language, 'en');
		storage.store('knox.gui.language', 'fr', StorageScope.PROFILE, StorageTarget.USER);
		assert.strictEqual(memory.store.state.language, 'en', 'unsupported values are ignored');
	});

	test('Settings Tools tab writes permissions that chat applies live', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const settings = createHarness({ storage, lock: KnoxGuiRoute.Config });
		await timeout(0);
		chat.store.patch({ overlay: 'models', mode: 'agent' });
		settings.store.patch({
			tools: [{ name: 'builtin_edit_file', group: 'Built-In' }],
			toolSettings: { builtin_edit_file: 'allowedWithoutPermission' },
		});
		settings.controller.cycleToolPermission('builtin_edit_file');
		assert.strictEqual(settings.store.state.toolSettings.builtin_edit_file, 'allowedWithPermission');
		assert.strictEqual(chat.store.state.toolSettings.builtin_edit_file, 'allowedWithPermission');
		assert.strictEqual(chat.store.state.overlay, 'models');
		assert.strictEqual(chat.store.state.mode, 'agent');
		const persisted = JSON.parse(storage.get(UI_STATE_KEY, StorageScope.PROFILE) ?? '{}') as { toolSettings?: Record<string, string>; overlay?: string };
		assert.strictEqual(persisted.toolSettings?.builtin_edit_file, 'allowedWithPermission');
		assert.strictEqual(persisted.overlay, 'models');
		settings.controller.toggleToolGroup('Built-In');
		assert.deepStrictEqual(chat.store.state.toolGroupExcluded, ['Built-In']);
	});

	test('Settings Prompts tab bookmarks apply to chat without wiping recent slashes', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const settings = createHarness({ storage, lock: KnoxGuiRoute.Config });
		await timeout(0);
		chat.store.patch({ profileId: 'local', recentSlash: ['ship'], bookmarkedSlash: [] });
		chat.controller.toggleBookmark('ship');
		assert.deepStrictEqual(chat.store.state.bookmarkedSlash, ['ship']);
		settings.store.patch({
			profileId: 'local',
			slashCommands: [{ name: 'commit', description: 'Commit changes', prompt: 'commit the work' }],
			bookmarkedSlash: ['ship'],
			recentSlash: [],
		});
		settings.controller.toggleBookmark('commit');
		assert.ok(settings.store.state.bookmarkedSlash.includes('commit'));
		assert.ok(chat.store.state.bookmarkedSlash.includes('commit'));
		assert.ok(chat.store.state.bookmarkedSlash.includes('ship'));
		assert.deepStrictEqual(chat.store.state.recentSlash, ['ship']);
	});

	test('Settings Models tab refreshes profiles, selects a model, and keeps the Add Model provider', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const settings = createHarness({ storage, lock: KnoxGuiRoute.Config });
		await timeout(0);
		chat.store.patch({ overlay: 'tools', mode: 'agent', addModelModalProvider: 'knoxchat' });
		settings.controller.setSettingsTab('models');
		assert.strictEqual(settings.store.state.settingsTab, 'models');
		assert.ok(settings.posted.some(message => message.messageType === 'config/refreshProfiles'));
		assert.ok(settings.posted.some(message => message.messageType === 'knoxchat/listModels'));
		assert.ok(settings.posted.some(message => message.messageType === 'openrouter/listModels'));
		settings.commands.length = 0;
		settings.controller.openAddModel('edit');
		assert.strictEqual(settings.store.state.addModelRole, 'chat');
		assert.ok(!settings.commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
		const grok = { title: 'Grok', provider: 'knoxchat', model: 'spacexai/grok' };
		settings.store.patch({
			profileId: 'p1',
			models: [grok],
			modelsByRole: { chat: [grok], edit: [], apply: [], viewRead: [], realTimeSearch: [] },
			selectedModelByRole: { chat: 'GPT-4o' },
			modelTitle: 'GPT-4o',
		});
		settings.controller.selectModel('chat', 'Grok');
		assert.strictEqual(settings.store.state.modelTitle, 'Grok');
		assert.ok(settings.posted.some(message => message.messageType === 'config/updateSelectedModel' && (message.data as { title?: string }).title === 'Grok'));
		chat.controller.applyConfig({
			config: {
				models: [grok],
				modelsByRole: { chat: [grok] },
				selectedModelByRole: { chat: { title: 'Grok' } },
				selectedModelTitle: 'Grok',
			},
		});
		assert.strictEqual(chat.store.state.modelTitle, 'Grok');
		assert.strictEqual(chat.store.state.overlay, 'tools');
		assert.strictEqual(chat.store.state.mode, 'agent');
		settings.store.patch({ addModelModalProvider: 'openrouter' });
		assert.strictEqual(chat.store.state.addModelModalProvider, 'openrouter');
		const persisted = JSON.parse(storage.get(UI_STATE_KEY, StorageScope.PROFILE) ?? '{}') as { addModelModalProvider?: string; overlay?: string; settingsTab?: string };
		assert.strictEqual(persisted.addModelModalProvider, 'openrouter');
		assert.strictEqual(persisted.settingsTab, 'models');
		assert.strictEqual(persisted.overlay, 'tools');
	});

	test('Connect in Settings Models selects the model for chat and configUpdate selects it in the composer', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const settings = createHarness({
			storage,
			lock: KnoxGuiRoute.Config,
			replies: { 'config/addModel': 'Anthropic: Claude Haiku 5.5' },
		});
		await timeout(0);
		chat.store.patch({ overlay: 'tools', mode: 'agent', modelTitle: 'DeepSeek V4.1 Flash', selectedModelByRole: { chat: 'DeepSeek V4.1 Flash' } });
		settings.store.patch({
			profileId: 'p1',
			settingsTab: 'models',
			modelTitle: 'DeepSeek V4.1 Flash',
			selectedModelByRole: { chat: 'DeepSeek V4.1 Flash', edit: 'Existing Sonnet 5.5' },
			models: [
				{ title: 'DeepSeek V4.1 Flash', provider: 'knoxchat', model: 'deepseek/deepseek-v4.1-flash' },
				{ title: 'Existing Sonnet 5.5', provider: 'knoxchat', model: 'anthropic/claude-sonnet-5.5' },
			],
		});
		settings.posted.length = 0;
		await settings.controller.addConfiguredModel('knoxchat', {
			title: 'Anthropic: Claude Haiku 5.5',
			params: { title: 'Anthropic: Claude Haiku 5.5', model: 'anthropic/claude-haiku-5.5', contextLength: 128000 },
		});
		const added = settings.posted.find(message => message.messageType === 'config/addModel');
		const addedModel = (added?.data as { model?: Record<string, unknown> } | undefined)?.model;
		assert.strictEqual(addedModel?.title, 'Anthropic: Claude Haiku 5.5');
		assert.deepStrictEqual(addedModel?.roles, ['chat', 'edit', 'apply', 'summarize', 'viewRead', 'realTimeSearch']);
		assert.strictEqual(settings.store.state.modelTitle, 'Anthropic: Claude Haiku 5.5');
		assert.strictEqual(settings.store.state.selectedModelByRole.chat, 'Anthropic: Claude Haiku 5.5');
		assert.strictEqual(settings.store.state.selectedModelByRole.edit, 'Anthropic: Claude Haiku 5.5');
		assert.ok(settings.posted.some(message => message.messageType === 'config/updateSelectedModel' && (message.data as { title?: string; role?: string }).title === 'Anthropic: Claude Haiku 5.5' && (message.data as { role?: string }).role === 'chat'));
		chat.controller.applyConfig({
			config: {
				models: [
					{ title: 'DeepSeek V4.1 Flash', provider: 'knoxchat', model: 'deepseek/deepseek-v4.1-flash' },
					{ title: 'Anthropic: Claude Haiku 5.5', provider: 'knoxchat', model: 'anthropic/claude-haiku-5.5' },
				],
				modelsByRole: {
					chat: [
						{ title: 'DeepSeek V4.1 Flash' },
						{ title: 'Anthropic: Claude Haiku 5.5' },
					],
				},
				selectedModelByRole: { chat: { title: 'Anthropic: Claude Haiku 5.5' } },
				selectedModelTitle: 'Anthropic: Claude Haiku 5.5',
			},
		});
		assert.strictEqual(chat.store.state.modelTitle, 'Anthropic: Claude Haiku 5.5');
		assert.strictEqual(chat.store.state.overlay, 'tools');
		assert.strictEqual(chat.store.state.mode, 'agent');
	});

	test('Connect does not add a duplicate when the catalog model is already connected', async () => {
		const { controller, store, posted } = createHarness({
			lock: KnoxGuiRoute.Config,
			replies: { 'config/addModel': 'Anthropic: Claude Haiku 5.5' },
		});
		await timeout(0);
		store.patch({
			settingsTab: 'models',
			models: [{ title: 'Anthropic: Claude Haiku 5.5', provider: 'openrouter', model: 'anthropic/claude-haiku-5.5' }],
			modelTitle: 'DeepSeek V4.1 Flash',
			selectedModelByRole: { chat: 'DeepSeek V4.1 Flash' },
		});
		posted.length = 0;
		await controller.addConfiguredModel('openrouter', {
			title: 'Anthropic: Claude Haiku 5.5',
			params: { title: 'Anthropic: Claude Haiku 5.5', model: 'anthropic/claude-haiku-5.5', contextLength: 128000 },
		});
		assert.ok(!posted.some(message => message.messageType === 'config/addModel'));
		assert.strictEqual(store.state.modelTitle, 'Anthropic: Claude Haiku 5.5');

		store.patch({ models: [], modelsByRole: { chat: [], edit: [], apply: [], viewRead: [], realTimeSearch: [] } });
		posted.length = 0;
		await controller.addConfiguredModel('openrouter', {
			title: 'Anthropic: Claude Haiku 5.5',
			params: { title: 'Anthropic: Claude Haiku 5.5', model: 'anthropic/claude-haiku-5.5', contextLength: 128000 },
		});
		assert.ok(posted.some(message => message.messageType === 'config/addModel'));
		posted.length = 0;
		await controller.addConfiguredModel('openrouter', {
			title: 'Anthropic: Claude Haiku 5.5',
			params: { title: 'Anthropic: Claude Haiku 5.5', model: 'anthropic/claude-haiku-5.5', contextLength: 128000 },
		});
		assert.ok(!posted.some(message => message.messageType === 'config/addModel'));
	});

	test('chat Add Model reaches Settings Connect and selects the composer model', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const chat = createHarness({ storage });
		const settings = createHarness({
			storage,
			lock: KnoxGuiRoute.Config,
			replies: { 'config/addModel': 'Grok' },
		});
		await timeout(0);
		chat.store.patch({ modelTitle: 'DeepSeek V4.1 Flash', selectedModelByRole: { chat: 'DeepSeek V4.1 Flash' } });
		chat.controller.openAddModel('edit');
		assert.strictEqual(settings.store.state.settingsTab, 'models');
		assert.strictEqual(settings.store.state.addModelRole, 'chat');
		assert.strictEqual(settings.store.state.addModelBulk, true);
		settings.store.patch({ profileId: 'p1', modelTitle: 'DeepSeek V4.1 Flash', selectedModelByRole: { chat: 'DeepSeek V4.1 Flash' } });
		settings.posted.length = 0;
		await settings.controller.addConfiguredModel('knoxchat', {
			title: 'Grok',
			params: { title: 'Grok', model: 'spacexai/grok' },
		});
		assert.strictEqual(settings.store.state.selectedModelByRole.edit, 'Grok');
		assert.strictEqual(settings.store.state.modelTitle, 'Grok');
		assert.ok(settings.posted.some(message => message.messageType === 'config/updateSelectedModel' && (message.data as { role?: string; title?: string }).role === 'chat' && (message.data as { title?: string }).title === 'Grok'));
		const added = settings.posted.find(message => message.messageType === 'config/addModel');
		assert.deepStrictEqual((added?.data as { model?: { roles?: string[] } } | undefined)?.model?.roles, ['chat', 'edit', 'apply', 'summarize', 'viewRead', 'realTimeSearch']);
	});

	test('stream response envelopes are not applied as host inbound', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		const history = store.state.history.length;
		await controller.handleInbound('llm/streamChat', { done: false, status: 'success', content: [{ content: 'Since' }] }, 'stream-1');
		await controller.handleInbound('newSession', { done: true, status: 'success', content: undefined }, 'ns-dup');
		assert.strictEqual(store.state.history.length, history);
	});

	for (const [name, route, tabBar] of [
		['Checkpoint Graph', KnoxGuiRoute.CheckpointGraph, '.knox-gui-checkpoint-tab-bar'],
		['Memory', KnoxGuiRoute.Memory, '.knox-gui-memory-tabbar'],
		['History', KnoxGuiRoute.History, '.knox-gui-history-header'],
		['Settings', KnoxGuiRoute.Config, '.knox-gui-settings-card'],
	] as const) {
		test(`${name} editor does not render a duplicate language toggle`, async () => {
			const { controller, store } = createHarness({ lock: route });
			await timeout(0);
			store.patch({ language: 'en', memoryTabHydrated: true });
			const parent = document.createElement('div');
			document.body.appendChild(parent);
			disposables.add({ dispose: () => parent.remove() });
			const hoverService = new class extends mock<IHoverService>() {
				override setupDelayedHover() {
					return { dispose() { } };
				}
			};
			const openerService = new class extends mock<IOpenerService>() {
				override async open(): Promise<boolean> {
					return true;
				}
			};
			const languageService = new class extends mock<ILanguageService>() {
				override getLanguageIdByLanguageName(): string | null {
					return null;
				}
				override isRegisteredLanguageId(): boolean {
					return false;
				}
				override requestBasicLanguageFeatures(): void { }
				override guessLanguageIdByFilepathOrFirstLine(): string | null {
					return null;
				}
			};
			const markdownRendererService = new class extends mock<IMarkdownRendererService>() {
				override render(markdown: IMarkdownString, options?: import('../../../../base/browser/markdownRenderer.js').MarkdownRenderOptions, target?: HTMLElement) {
					return renderMarkdown(markdown, options, target);
				}
				override setDefaultCodeBlockRenderer(): void { }
			};
			const widget = disposables.add(new KnoxGuiWidget(parent, controller, openerService, hoverService, languageService, { getModel: () => null } as unknown as IModelService, markdownRendererService));
			assert.ok(widget.root.querySelector(tabBar));
			assert.strictEqual(widget.root.querySelector(`${tabBar} [data-testid="knox-gui-language-toggle"]`), null);
		});
	}

	test('KN-346 focusEdit / addCodeToEdit / Esc exit the native composer', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			history: [{ id: 'u1', role: 'user', content: 'hello' }],
			sessionId: 'prev',
			mode: 'agent',
		});
		await controller.handleInbound('focusEdit', undefined, 'fe-1');
		assert.strictEqual(store.state.mode, 'edit');
		assert.strictEqual(store.state.inputFocused, true);
		assert.strictEqual(store.state.editStatus, 'not-started');
		assert.strictEqual(store.state.history.length, 0);
		assert.notStrictEqual(store.state.sessionId, 'prev');
		assert.ok(posted.some(message => message.messageType === 'history/save'));

		await controller.handleInbound('addCodeToEdit', {
			filepath: 'file:///src/a.ts',
			contents: 'const x = 1;',
			range: { start: { line: 0, character: 0 }, end: { line: 0, character: 12 } },
		}, 'add-1');
		assert.strictEqual(store.state.codeToEdit.length, 1);
		assert.strictEqual(store.state.codeToEdit[0].filepath, 'file:///src/a.ts');
		await controller.handleInbound('addCodeToEdit', {
			filepath: 'file:///src/a.ts',
			contents: 'const x = 1;',
			range: { start: { line: 0, character: 0 }, end: { line: 0, character: 12 } },
		}, 'add-2');
		assert.strictEqual(store.state.codeToEdit.length, 1);

		posted.length = 0;
		await controller.handleInbound('exitEditMode', undefined, 'ex-1');
		assert.strictEqual(store.state.mode, 'agent');
		assert.strictEqual(store.state.codeToEdit.length, 0);
		assert.ok(posted.some(message => message.messageType === 'edit/exit'));
		assert.ok(posted.some(message => message.messageType === 'rejectDiff'));

		store.patch({ mode: 'agent', history: [{ id: 'u2', role: 'user', content: 'ask' }], sessionId: 'chat-prev' });
		await controller.handleInbound('focusEdit', undefined, 'fe-2');
		assert.strictEqual(store.state.mode, 'edit');
		assert.strictEqual(store.state.editReturnMode, 'agent');
		await controller.handleInbound('exitEditMode', undefined, 'ex-2');
		assert.strictEqual(store.state.mode, 'agent');
	});

	test('NP-02 host newSession leaves edit mode: rejects diffs, posts edit/exit, keeps the fresh session', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'history/list': [{ sessionId: 'last', title: 'Last', dateCreated: '1' }],
				'history/load': { sessionId: 'last', title: 'Last', history: [{ message: { role: 'user', content: 'hi' } }] },
			},
		});
		await timeout(0);
		store.patch({
			mode: 'agent',
			editReturnMode: 'agent',
			sessionId: 'edit-session',
			history: [{ id: 'e', role: 'user', content: 'edit this' }],
		});
		await controller.handleInbound('focusEdit', undefined, 'np02-fe');
		assert.strictEqual(store.state.mode, 'edit');
		store.patch({ codeToEdit: [{ filepath: 'file:///src/a.ts', contents: 'x', range: { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } } }] });
		posted.length = 0;
		await controller.handleInbound('newSession', undefined, 'np02-ns');
		assert.strictEqual(store.state.mode, 'agent');
		assert.strictEqual(store.state.codeToEdit.length, 0);
		assert.ok(posted.some(message => message.messageType === 'rejectDiff'));
		assert.ok(posted.some(message => message.messageType === 'edit/exit'));
		assert.notStrictEqual(store.state.sessionId, 'last', 'new session must not be replaced by the last saved session');
		assert.strictEqual(store.state.history.length, 0);
	});

	test('NP-06 highlightedCode keeps two ranges of one file but drops an exact duplicate', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		const rif = (start: number, end: number) => ({ rangeInFileWithContents: { filepath: 'file:///src/a.ts', contents: 'x', range: { start: { line: start, character: 0 }, end: { line: end, character: 1 } } } });
		await controller.handleInbound('highlightedCode', rif(0, 2), 'np06-a');
		await controller.handleInbound('highlightedCode', rif(5, 8), 'np06-b');
		await controller.handleInbound('highlightedCode', rif(5, 8), 'np06-c');
		const blocks = store.state.inputDoc.filter(block => block.type === 'codeBlock');
		assert.strictEqual(blocks.length, 2);
		assert.deepStrictEqual(blocks.map(block => block.type === 'codeBlock' ? block.itemName : ''), ['a.ts (1-3)', 'a.ts (6-9)']);
	});

	test('NP-12 host addApiKey opens Settings Models and answers the request', async () => {
		const { controller, store, posted, commands } = createHarness({ silent: ['addApiKey'] });
		await timeout(0);
		await controller.handleInbound('addApiKey', undefined, 'np12');
		assert.strictEqual(store.state.settingsTab, 'models');
		assert.ok(commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
		assert.ok(posted.some(message => message.messageId === 'np12'));
	});

	test('NP-07 isKnoxInputFocused only answers true on the chat page', async () => {
		const { controller, store, posted } = createHarness({ silent: ['isKnoxInputFocused'] });
		await timeout(0);
		const reply = (id: string) => posted.filter(message => message.messageId === id).at(-1)?.data;
		store.patch({ inputFocused: true });
		await controller.handleInbound('isKnoxInputFocused', undefined, 'np07-a');
		assert.strictEqual(reply('np07-a'), true);
		store.navigate('/config');
		store.patch({ inputFocused: true });
		await controller.handleInbound('isKnoxInputFocused', undefined, 'np07-b');
		assert.strictEqual(reply('np07-b'), false);
	});

	test('NP-22 focusEditWithoutClear enters edit mode now but focuses the composer after 2 s', () => runWithFakedTimers({ useFakeTimers: true }, async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.handleInbound('focusEditWithoutClear', undefined, 'np22');
		assert.strictEqual(store.state.mode, 'edit');
		assert.strictEqual(store.state.inputFocused, false, 'focus waits for the delay');
		await timeout(2100);
		assert.strictEqual(store.state.inputFocused, true);
	}));

	test('NP-28 the draft session is not written while streaming and is flushed once the stream ends (persistControl)', () => runWithFakedTimers({ useFakeTimers: true }, async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const { store } = createHarness({ storage });
		await timeout(0);
		store.patch({ setupComplete: true, sessionId: 'persist-1', isStreaming: true, history: [{ id: 'u', role: 'user', content: 'draft body' }] });
		await timeout(2500);
		assert.strictEqual(storage.get(DRAFT_SESSION_KEY, StorageScope.WORKSPACE), undefined, 'no write on stream tokens');
		store.patch({ isStreaming: false });
		await timeout(2500);
		assert.ok(storage.get(DRAFT_SESSION_KEY, StorageScope.WORKSPACE)?.includes('draft body'), 'the last state is flushed after streaming');
	}));

	test('leftover Chat N session tabs are dropped on restore and New Chat does not stack another empty tab', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		storage.store(TABS_KEY, JSON.stringify({
			tabs: [
				{ id: 't1', title: 'Chat 1', sessionId: 's1' },
				{ id: 't2', title: 'Chat 2', sessionId: 's2' },
				{ id: 't3', title: 'Use rust', sessionId: 's3' },
			],
			activeTabId: 't3',
		}), StorageScope.WORKSPACE, StorageTarget.MACHINE);
		const { controller, store } = createHarness({ storage });
		await timeout(0);
		assert.deepStrictEqual(store.state.tabs.map(tab => tab.id), ['t3']);
		assert.strictEqual(store.state.activeTabId, 't3');
		store.patch({ sessionId: 'empty', history: [], tabs: [{ id: 'cur', title: 'New Chat', sessionId: 'empty' }], activeTabId: 'cur' });
		await controller.newSession();
		assert.strictEqual(store.state.tabs.length, 1);
		assert.strictEqual(store.state.sessionId, 'empty');
		store.patch({
			history: [{ id: 'u', role: 'user', content: 'hello' }],
			sessionTitle: 'hello',
			tabs: [{ id: 'cur', title: 'hello', sessionId: 'empty' }],
			activeTabId: 'cur',
		});
		await controller.newSession();
		assert.strictEqual(store.state.history.length, 0);
		assert.notStrictEqual(store.state.sessionId, 'empty');
		assert.strictEqual(store.state.tabs.length, 2);
		assert.ok(store.state.tabs.some(tab => tab.sessionId === 'empty' && tab.title === 'hello'));
		assert.ok(store.state.tabs.some(tab => tab.sessionId === store.state.sessionId && tab.title === 'New Chat'));
	});

	test('K-042 typing while the agent runs queues the message, persists it, and restores it after a reload', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const { controller, store } = createHarness({ storage });
		await timeout(0);
		store.patch({ setupComplete: true, sessionId: 'q-1', isStreaming: true, history: [{ id: 'u', role: 'user', content: 'first' }] });
		store.setInput('and then fix the tests');
		await controller.submit();
		assert.deepStrictEqual(store.state.messageQueue.map(m => [m.sessionId, m.text]), [['q-1', 'and then fix the tests']]);
		assert.strictEqual(store.state.history.length, 1, 'nothing was sent yet');
		assert.strictEqual(store.state.inputDoc.length > 0 ? JSON.stringify(store.state.inputDoc).includes('fix the tests') : false, false, 'the composer is cleared');
		assert.ok(storage.get('knox.gui.messageQueue', StorageScope.WORKSPACE)?.includes('fix the tests'), 'written on every change');
		store.setInput('   ');
		await controller.submit();
		assert.strictEqual(store.state.messageQueue.length, 1, 'blank input is not queued');
		const reloaded = createHarness({ storage });
		await timeout(0);
		assert.deepStrictEqual(reloaded.store.state.messageQueue.map(m => m.text), ['and then fix the tests']);
		assert.strictEqual(reloaded.store.state.isStreaming, false, 'a restored queue is never sent by itself');
		reloaded.controller.removeQueuedMessage(reloaded.store.state.messageQueue[0].id);
		assert.strictEqual(storage.get('knox.gui.messageQueue', StorageScope.WORKSPACE), undefined, 'an empty queue clears the storage key');
	});

	test('K-043 pins persist, content search fills snippets, and fork saves a cut copy as a new session', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const { controller, store, posted } = createHarness({
			storage,
			replies: {
				'history/search': [{ sessionId: 'old', snippet: '…the needle…' }],
				'history/save': null,
				'history/load': { sessionId: 'fork-loaded', title: 'Chat (fork)', history: [{ message: { role: 'user', content: 'q1' } }] },
			},
		});
		await timeout(0);
		controller.togglePinnedSession('old');
		assert.deepStrictEqual(store.state.pinnedSessionIds, ['old']);
		const reloaded = createHarness({ storage });
		await timeout(0);
		assert.deepStrictEqual(reloaded.store.state.pinnedSessionIds, ['old']);

		controller.searchHistoryContent('n');
		await timeout(300);
		assert.ok(!posted.some(m => m.messageType === 'history/search'), 'one character is not searched');
		controller.searchHistoryContent('needle');
		await timeout(300);
		assert.deepStrictEqual(store.state.historyContentHits, { old: '…the needle…' });
		controller.searchHistoryContent('');
		assert.deepStrictEqual(store.state.historyContentHits, {});

		store.patch({
			sessionId: 'src', sessionTitle: 'Chat',
			history: [
				{ id: 'u1', role: 'user', content: 'q1' }, { id: 'a1', role: 'assistant', content: 'r1' },
				{ id: 'u2', role: 'user', content: 'q2' }, { id: 'a2', role: 'assistant', content: 'r2' },
			],
		});
		await controller.forkSession(2);
		const saves = posted.filter(m => m.messageType === 'history/save');
		const fork = saves[saves.length - 1].data as { sessionId: string; title: string; history: unknown[] };
		assert.notStrictEqual(fork.sessionId, 'src');
		assert.strictEqual(fork.history.length, 2, 'forking at a user message stops before it');
		assert.ok(fork.title.endsWith('(fork)'));
		assert.strictEqual(store.state.sessionId, 'fork-loaded');
		assert.ok(JSON.stringify(store.state.inputDoc).includes('q2'), 'the user message is offered for editing');
	});

	test('I-08 leaving edit mode reloads the newest workspace session, else opens a new chat', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'history/list': [{ sessionId: 'last', title: 'Last', dateCreated: '1' }],
				'history/load': { sessionId: 'last', title: 'Last', history: [{ message: { role: 'user', content: 'hi' } }] },
			},
		});
		await timeout(0);
		controller.workspaceDirectory = '/repo';
		store.patch({ mode: 'edit', sessionId: 'edit-session', history: [{ id: 'e', role: 'user', content: 'edit this' }] });
		await controller.exitEditMode();
		assert.strictEqual(store.state.mode, 'agent');
		assert.strictEqual(store.state.sessionId, 'last');
		assert.ok(posted.some(message => message.messageType === 'history/list'));

		const bare = createHarness();
		await timeout(0);
		bare.store.patch({ mode: 'edit', sessionId: 'edit-session', history: [{ id: 'e', role: 'user', content: 'edit this' }] });
		await bare.controller.exitEditMode();
		assert.notStrictEqual(bare.store.state.sessionId, 'edit-session');
		assert.strictEqual(bare.store.state.history.length, 0);
	});

	test('KN-346 composer Escape exits edit mode', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			mode: 'edit',
			codeToEdit: [{ filepath: 'file:///src/a.ts', range: { start: { line: 0 }, end: { line: 1 } } }],
		});
		const parent = document.createElement('div');
		document.body.appendChild(parent);
		disposables.add({ dispose: () => parent.remove() });
		const hoverService = new class extends mock<IHoverService>() {
			override setupDelayedHover() {
				return { dispose() { } };
			}
		};
		const openerService = new class extends mock<IOpenerService>() {
			override async open(): Promise<boolean> {
				return true;
			}
		};
		const languageService = new class extends mock<ILanguageService>() {
			override getLanguageIdByLanguageName(): string | null {
				return null;
			}
			override isRegisteredLanguageId(): boolean {
				return false;
			}
			override requestBasicLanguageFeatures(): void { }
			override guessLanguageIdByFilepathOrFirstLine(): string | null {
				return null;
			}
		};
		const markdownRendererService = new class extends mock<IMarkdownRendererService>() {
			override render(markdown: IMarkdownString, options?: import('../../../../base/browser/markdownRenderer.js').MarkdownRenderOptions, target?: HTMLElement) {
				return renderMarkdown(markdown, options, target);
			}
			override setDefaultCodeBlockRenderer(): void { }
		};
		const widget = disposables.add(new KnoxGuiWidget(parent, controller, openerService, hoverService, languageService, { getModel: () => null } as unknown as IModelService, markdownRendererService));
		const editor = widget.root.querySelector('[data-testid="knox-gui-input"]') as HTMLElement | null;
		assert.ok(editor);
		editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
		await timeout(0);
		assert.strictEqual(store.state.mode, 'agent');
		assert.ok(posted.some(message => message.messageType === 'edit/exit'));
	});

	test('KN-346 single-range submit posts edit/sendPrompt', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			mode: 'edit',
			modelTitle: 'GPT-4o',
			codeToEdit: [{
				filepath: 'file:///src/a.ts',
				contents: 'const x = 1;',
				range: { start: { line: 0, character: 0 }, end: { line: 0, character: 12 } },
			}],
		});
		store.setInput('rename x to y');
		await controller.submit();
		await timeout(0);
		const send = posted.find(message => message.messageType === 'edit/sendPrompt');
		assert.ok(send);
		const data = send.data as { prompt?: string; range?: { filepath?: string }; selectedModelTitle?: string };
		assert.ok(String(data.prompt).includes('rename x to y'));
		assert.strictEqual(data.range?.filepath, 'file:///src/a.ts');
		assert.strictEqual(data.selectedModelTitle, 'GPT-4o');
		assert.strictEqual(store.state.editStatus, 'streaming');
		assert.ok(!posted.some(message => message.messageType === 'llm/streamChat'));
	});

	test('KN-350 setMode posts setAgentMode for Agent vs Edit', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		assert.strictEqual(store.state.mode, 'agent');
		controller.setMode('edit');
		assert.strictEqual(store.state.mode, 'edit');
		assert.ok(posted.some(message => message.messageType === 'setAgentMode' && (message.data as { active?: boolean }).active === false));
		posted.length = 0;
		await controller.exitEditMode('agent', { restoreLastSession: false });
		assert.strictEqual(store.state.mode, 'agent');
		assert.ok(posted.some(message => message.messageType === 'setAgentMode' && (message.data as { active?: boolean }).active === true));
		posted.length = 0;
		controller.setMode('agent');
		assert.ok(!posted.some(message => message.messageType === 'setAgentMode'));
	});

	test('KN-350 agentModeChanged can force Agent on; turning it off no longer switches to Chat', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		assert.strictEqual(store.state.mode, 'agent');
		await controller.handleInbound('agentModeChanged', { active: false }, 'am-off');
		assert.strictEqual(store.state.mode, 'agent');
		await controller.handleInbound('agentModeChanged', { active: true }, 'am-on');
		assert.strictEqual(store.state.mode, 'agent');
		await controller.handleInbound('setAgentMode', {
			done: true,
			status: 'success',
			content: { success: true, active: true },
		}, 'am-reply');
		assert.strictEqual(store.state.mode, 'agent');
		store.patch({ mode: 'edit' });
		await controller.handleInbound('agentModeChanged', { active: false }, 'am-edit');
		assert.strictEqual(store.state.mode, 'edit');
	});

	test('KN-350 agent tab stays Agent even when the model cannot call tools', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		assert.strictEqual(store.state.mode, 'agent');
		controller.applyConfig({
			config: {
				models: [{ title: 'Local', provider: 'ollama', model: 'llama3' }],
				selectedModelTitle: 'Local',
			},
		});
		assert.strictEqual(store.state.toolsSupported, true);
		assert.strictEqual(store.state.mode, 'agent');
		assert.ok(!posted.some(message => message.messageType === 'setAgentMode' && (message.data as { active?: boolean }).active === false));
		posted.length = 0;
		controller.applyConfig({
			config: {
				models: [{ title: 'Local', provider: 'ollama', model: 'llama3', capabilities: { tools: false } }],
				selectedModelTitle: 'Local',
			},
		});
		assert.strictEqual(store.state.toolsSupported, false);
		assert.strictEqual(store.state.mode, 'agent');
		assert.ok(!posted.some(message => message.messageType === 'setAgentMode' && (message.data as { active?: boolean }).active === false));
		posted.length = 0;
		controller.applyConfig({
			config: {
				models: [{ title: 'Local', provider: 'ollama', model: 'llama3', capabilities: { tools: true } }],
				selectedModelTitle: 'Local',
			},
		});
		assert.strictEqual(store.state.toolsSupported, true);
		assert.strictEqual(store.state.mode, 'agent');
	});

	test('KN-371 toolsSupported follows /v1/models catalog instead of provider name', async () => {
		const grok = { title: 'Grok', provider: 'knoxchat', model: 'spacexai/grok-4.7' };
		const { controller, store } = createHarness();
		await timeout(0);
		controller.applyConfig({
			config: {
				models: [grok],
				selectedModelTitle: 'Grok',
			},
		});
		assert.strictEqual(store.state.toolsSupported, true);
		assert.strictEqual(store.state.mode, 'agent');
		knoxGuiSeedModelCatalog([{ id: 'spacexai/grok-4.7', supportedParameters: ['tools', 'tool_choice'] }]);
		controller.selectModel('chat', 'Grok');
		assert.strictEqual(store.state.toolsSupported, true);
		assert.strictEqual(store.state.mode, 'agent');

		const loaded = createHarness({
			listModels: [
				{ id: 'spacexai/grok-4.7', name: 'Grok', supported_parameters: ['tools'] },
				{ id: 'chat-only', name: 'Chat', supported_parameters: ['temperature'] },
			],
		});
		await loaded.controller.loadKnoxChatModels();
		loaded.controller.applyConfig({
			config: {
				models: [grok],
				selectedModelTitle: 'Grok',
			},
		});
		assert.strictEqual(loaded.store.state.toolsSupported, true);
		assert.ok(loaded.store.state.knoxChatModels.some(model => model.model === 'spacexai/grok-4.7' && model.supportsTools === true));
		assert.ok(loaded.store.state.knoxChatModels.some(model => model.model === 'chat-only' && model.supportsTools !== true));
	});

	test('KN-354 addImageAttachment appends composer images and focuses input', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.handleInbound('addImageAttachment', {
			imageUrl: 'data:image/png;base64,QQ==',
			name: 'screenshot.png',
		}, 'img-1');
		assert.strictEqual(store.state.images.length, 1);
		assert.strictEqual(store.state.images[0].name, 'screenshot.png');
		assert.strictEqual(store.state.images[0].imageUrl, 'data:image/png;base64,QQ==');
		assert.strictEqual(store.state.inputFocused, true);
		await controller.handleInbound('addImageAttachment', {
			imageUrl: 'data:image/png;base64,Qg==',
		}, 'img-2');
		assert.strictEqual(store.state.images.length, 2);
		assert.strictEqual(store.state.images[1].name, 'image');
		await controller.handleInbound('addImageAttachment', { name: 'no-url' }, 'img-skip');
		assert.strictEqual(store.state.images.length, 2);
	});

	test('KN-360 oauth/update patches connected handle and failed error kinds', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.handleInbound('knoxchat/oauth/update', {
			state: 'success',
			account: { userId: 9, username: 'knox', tokenId: 1, connectedAt: 0 },
		}, 'oauth-1');
		assert.strictEqual(store.state.oauthConnected, true);
		assert.strictEqual(store.state.oauthHandle, '@knox');
		assert.strictEqual(store.state.oauthStatus, 'success');
		assert.strictEqual(store.state.oauthError, undefined);
		await controller.handleInbound('knoxchat/oauth/update', {
			state: 'failed',
			error: 'denied',
		}, 'oauth-2');
		assert.strictEqual(store.state.oauthConnected, false);
		assert.strictEqual(store.state.oauthError, 'denied');
		assert.strictEqual(store.state.oauthStatus, 'failed');
		await controller.handleInbound('knoxchat/oauth/update', {
			state: 'waiting_for_consent',
		}, 'oauth-3');
		assert.strictEqual(store.state.oauthStatus, 'waiting_for_consent');
		assert.strictEqual(store.state.oauthError, undefined);
	});

	test('openrouter/oauth/update patches a parallel session without touching KnoxChat oauth', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.handleInbound('openrouter/oauth/update', {
			state: 'success',
			account: { label: 'KnoxCoder', creatorUserId: 'user_abc', keyHash: 'deadbeef', connectedAt: 0 },
		}, 'or-oauth-1');
		assert.strictEqual(store.state.openrouterOauthConnected, true);
		assert.strictEqual(store.state.openrouterOauthHandle, 'KnoxCoder');
		assert.strictEqual(store.state.openrouterOauthStatus, 'success');
		assert.strictEqual(store.state.openrouterOauthKeyHash, 'deadbeef');
		assert.strictEqual(store.state.oauthConnected, false);
		await controller.handleInbound('openrouter/oauth/update', {
			state: 'failed',
			error: 'denied',
		}, 'or-oauth-2');
		assert.strictEqual(store.state.openrouterOauthConnected, false);
		assert.strictEqual(store.state.openrouterOauthError, 'denied');
		assert.strictEqual(store.state.openrouterOauthStatus, 'failed');
		await controller.handleInbound('openrouter/oauth/update', {
			state: 'waiting_for_consent',
		}, 'or-oauth-3');
		assert.strictEqual(store.state.openrouterOauthStatus, 'waiting_for_consent');
		assert.strictEqual(store.state.openrouterOauthError, undefined);
	});

	test('openrouter/listModels fixture populates a searchable catalog', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'openrouter/listModels': [
					{ id: 'anthropic/claude-sonnet-4.6', name: 'Claude Sonnet 4.6', supported_parameters: ['tools'] },
					{ id: 'openai/gpt-4o', name: 'GPT-4o', supported_parameters: ['temperature'] },
				],
			},
		});
		await timeout(0);
		posted.length = 0;
		await controller.loadOpenRouterModels();
		assert.ok(posted.some(message => message.messageType === 'openrouter/listModels'));
		assert.ok(store.state.openrouterModels.some(model => model.model === 'anthropic/claude-sonnet-4.6' && model.supportsTools === true));
		assert.ok(store.state.openrouterModels.some(model => model.model === 'openai/gpt-4o' && model.supportsTools !== true));
		assert.strictEqual(store.state.openrouterModelsLoading, false);
	});

	test('openrouter/listModels uses ~latest alias floor pricing from GET /api/v1/models', async () => {
		const { controller, store } = createHarness({
			replies: {
				'openrouter/listModels': [
					{
						id: 'z-ai/glm-5.3-flash',
						name: 'Z.ai: GLM 5.3 Flash',
						pricing: { prompt: '0.00000015', completion: '0.0000005' },
					},
					{
						id: '~z-ai/glm-flash-latest',
						name: 'Z.ai: GLM Flash Latest',
						alias_target: { name: 'Z.ai: GLM 5.3 Flash', slug: 'z-ai/glm-5.3-flash' },
						pricing: { prompt: '0.00000002', completion: '0.0000002475' },
					},
				],
			},
		});
		await timeout(0);
		await controller.loadOpenRouterModels();
		const flash = store.state.openrouterModels.find(model => model.model === 'z-ai/glm-5.3-flash');
		assert.ok(flash?.pricing);
		assert.deepStrictEqual(formatModelPricingPerMillion(flash.pricing), {
			badge: '$0.02/0.2475',
			title: '$0.02 / $0.2475 per 1M tokens',
		});
	});

	test('openrouter/listModels error leaves the catalog empty for cannotLoadModels', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.loadOpenRouterModels();
		assert.deepStrictEqual(store.state.openrouterModels, []);
		assert.strictEqual(store.state.openrouterModelsLoading, false);
	});

	test('navigating to /addModel/provider/openrouter requests openrouter/listModels', async () => {
		const { controller, posted } = createHarness({
			replies: {
				'openrouter/listModels': [{ id: 'openai/gpt-4o', name: 'GPT-4o' }],
			},
		});
		await timeout(0);
		posted.length = 0;
		controller.store.navigate('/addModel/provider/openrouter');
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'openrouter/listModels'));
	});

	test('OpenRouter connect with OAuth omits apiKey; pasted key is stored on the model', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.navigate('/addModel/provider/openrouter');
		store.patch({
			openrouterOauthConnected: true,
			openrouterSelectedModel: 'openai/gpt-4o',
			openrouterModels: [{ title: 'GPT-4o', model: 'openai/gpt-4o', category: 'OpenAI', contextLength: 128000 }],
			addModelDraft: {},
		});
		posted.length = 0;
		await controller.addConfiguredModel('openrouter', {
			title: 'GPT-4o',
			params: { title: 'GPT-4o', model: 'openai/gpt-4o', contextLength: 128000 },
		});
		const oauthAdd = posted.find(message => message.messageType === 'config/addModel');
		const oauthModel = (oauthAdd?.data as { model?: Record<string, unknown> } | undefined)?.model;
		assert.strictEqual(oauthModel?.provider, 'openrouter');
		assert.ok(!oauthModel?.apiKey);

		store.navigate('/addModel/provider/openrouter');
		store.patch({
			models: [],
			modelsByRole: { chat: [], edit: [], apply: [], viewRead: [], realTimeSearch: [] },
			openrouterOauthConnected: false,
			addModelDraft: { apiKey: 'sk-or-v1-paste' },
		});
		posted.length = 0;
		await controller.addConfiguredModel('openrouter', {
			title: 'GPT-4o',
			params: { title: 'GPT-4o', model: 'openai/gpt-4o', contextLength: 128000 },
		});
		const pastedAdd = posted.find(message => message.messageType === 'config/addModel');
		const pastedModel = (pastedAdd?.data as { model?: Record<string, unknown> } | undefined)?.model;
		assert.strictEqual(pastedModel?.provider, 'openrouter');
		assert.strictEqual(pastedModel?.apiKey, 'sk-or-v1-paste');
	});

	test('KN-370 setTheme and setColors patch token colors and CSS vars', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.handleInbound('setTheme', {
			theme: {
				base: 'vs',
				rules: [{ token: 'keyword', foreground: '0000ff' }],
				colors: { 'editor.background': '#ffffff' },
			},
		}, 'theme-1');
		assert.strictEqual(store.state.vscTheme?.base, 'vs');
		assert.strictEqual(store.state.vscColors['--vscode-editor-background'], '#ffffff');
		assert.strictEqual(store.state.vscTokenColors['.hljs-keyword'], '#0000ff');
		await controller.handleInbound('setColors', {
			'--vscode-button-background': '#159994',
		}, 'colors-1');
		assert.strictEqual(store.state.vscColors['--vscode-button-background'], '#159994');
		assert.strictEqual(store.state.vscColors['--vscode-editor-background'], '#ffffff');
		await controller.handleInbound('setTheme', { unused: true }, 'theme-skip');
		assert.strictEqual(store.state.vscTheme?.base, 'vs');
	});

	test('S-14 /stats does not request local token tables', async () => {
		const { controller, posted } = createHarness();
		await timeout(0);
		await controller.onNavigated('/stats');
		assert.ok(!posted.some(message => message.messageType.startsWith('stats/')));
	});

	test('KN-373 answerAskUser writes the answers as tool output without tools/call', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		const args = JSON.stringify({ questions: [{ id: 'q1', prompt: 'Pick?', options: ['a'] }] });
		store.patch({
			history: [{
				id: 'a',
				role: 'assistant',
				content: '',
				toolCalls: [{
					id: 'ask-1',
					name: 'builtin_ask_user',
					arguments: args,
					status: 'generated',
					parsedArgs: { questions: [{ id: 'q1', prompt: 'Pick?', options: ['a'] }] },
					questions: [{ id: 'q1', prompt: 'Pick?', options: ['a'] }],
				}],
			}],
		});
		controller.answerAskUser('ask-1', { q1: 'a' });
		const call = controller.findTool('ask-1');
		assert.strictEqual(call?.status, 'done');
		assert.strictEqual(call?.arguments, args);
		assert.deepStrictEqual(call?.answers, { q1: 'a' });
		assert.strictEqual(call?.output, 'Q: Pick?\nA: a');
		await timeout(0);
		assert.ok(!posted.some(message => message.messageType === 'tools/call'));
		assert.ok(posted.some(message => message.messageType === 'brain/store'));
	});

	test('invalid ask_user arguments settle with an error instead of blocking the turn', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			history: [{
				id: 'a',
				role: 'assistant',
				content: '',
				toolCalls: [{
					id: 'ask-empty',
					name: 'builtin_ask_user',
					arguments: '{}',
					status: 'generated',
					parsedArgs: {},
				}],
			}],
		});
		await controller.resolveTools([controller.findTool('ask-empty')!]);
		const empty = controller.findTool('ask-empty');
		assert.strictEqual(empty?.status, 'done');
		assert.ok(empty?.output?.includes('No valid questions were provided'));
		assert.ok(!posted.some(message => message.messageType === 'tools/call'));

		store.patch({
			history: [{
				id: 'a2',
				role: 'assistant',
				content: '',
				toolCalls: [{
					id: 'ask-cursor',
					name: 'AskQuestion',
					arguments: JSON.stringify({
						title: 'Which syscall to add?',
						questions: [{ id: 'syscall', options: [{ id: 'a', label: 'ENOSYS stub' }] }],
					}),
					status: 'generated',
					parsedArgs: {
						title: 'Which syscall to add?',
						questions: [{ id: 'syscall', options: [{ id: 'a', label: 'ENOSYS stub' }] }],
					},
				}],
			}],
		});
		await controller.resolveTools([controller.findTool('ask-cursor')!]);
		const recovered = controller.findTool('ask-cursor');
		assert.strictEqual(recovered?.status, 'generated');
		assert.strictEqual(recovered?.questions?.[0]?.prompt, 'Which syscall to add?');
		assert.deepStrictEqual(recovered?.questions?.[0]?.options, ['ENOSYS stub']);
	});

	test('denyTool writes the permission-denied output and continues the turn', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			toolsSupported: false, // the continuation is a plain stream here; shared-turn denial is covered below
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{
					id: 'a',
					role: 'assistant',
					content: '',
					toolCalls: [{ id: 'w-1', name: 'builtin_write_file', arguments: '{}', status: 'generated' }],
				},
			],
		});
		controller.denyTool('w-1');
		const call = controller.findTool('w-1');
		assert.strictEqual(call?.status, 'done');
		assert.ok(call?.output?.startsWith('Blocked: this tool was not approved.'));
		await timeout(0);
		const stream = posted.find(message => message.messageType === 'llm/streamChat');
		assert.ok(stream, 'denial continues with another model round');
		const messages = (stream.data as { messages: Array<{ role: string; toolCallId?: string; content: unknown }> }).messages;
		assert.ok(messages.some(message => message.role === 'tool' && message.toolCallId === 'w-1'));
	});

	test('A-09 a hard policy deny writes the denied output without running the tool', async () => {
		const { controller, store, posted } = createHarness({
			replies: { 'knox/evaluateToolPolicy': { hardDeny: true, autoApproved: false, reason: 'Path ~/.ssh/id_rsa is denied' } },
		});
		await timeout(0);
		const pending = { id: 'r-1', name: 'builtin_read_file', arguments: '{"filepath":"~/.ssh/id_rsa"}', status: 'generated' as const };
		store.patch({ history: [{ id: 'u', role: 'user', content: 'go' }, { id: 'a', role: 'assistant', content: '', toolCalls: [pending] }] });
		await controller.resolveTools([pending]);
		const call = controller.findTool('r-1');
		assert.strictEqual(call?.status, 'done');
		assert.ok(call?.output?.startsWith('Blocked: this tool was not approved.'));
		assert.ok(!posted.some(message => message.messageType === 'tools/call'));
		const soul = posted.find(message => message.messageType === 'brain/recordSoulEvent');
		assert.deepStrictEqual((soul?.data as { kind: string; summary: string }).kind, 'tool_denied');
		assert.strictEqual((soul?.data as { summary: string }).summary, 'Path ~/.ssh/id_rsa is denied');
		const policy = posted.find(message => message.messageType === 'knox/evaluateToolPolicy');
		assert.deepStrictEqual((policy?.data as { args: unknown }).args, { filepath: '~/.ssh/id_rsa' });
	});

	test('A-09 policy ask keeps a call pending even in fullAuto; the local fallback still guards checkpoint restore', async () => {
		const { controller, store, posted } = createHarness({
			replies: { 'knox/evaluateToolPolicy': { hardDeny: false, autoApproved: false } },
		});
		await timeout(0);
		const pending = { id: 'w-1', name: 'builtin_write_file', arguments: '{"filepath":"/etc/hosts"}', status: 'generated' as const };
		store.patch({ permissionMode: 'fullAuto', history: [{ id: 'u', role: 'user', content: 'go' }, { id: 'a', role: 'assistant', content: '', toolCalls: [pending] }] });
		await controller.resolveTools([pending]);
		assert.strictEqual(controller.findTool('w-1')?.status, 'generated');
		assert.ok(!posted.some(message => message.messageType === 'tools/call'));

		const fallback = createHarness();
		await timeout(0);
		const restore = { id: 'c-1', name: 'builtin_workspace_checkpoint', arguments: '{"action":"restore"}', status: 'generated' as const };
		fallback.store.patch({ permissionMode: 'fullAuto', history: [{ id: 'u', role: 'user', content: 'go' }, { id: 'a', role: 'assistant', content: '', toolCalls: [restore] }] });
		await fallback.controller.resolveTools([restore]);
		assert.strictEqual(fallback.controller.findTool('c-1')?.status, 'generated');
	});

	test('A-17 /autonomous runs the core loop, routes approvals to it and appends the final result', async () => {
		const { controller, store, posted } = createHarness({
			replies: { 'brain/runAutonomousLoop': { success: true, iterations: 2, final_result: 'Fixed the panic.', cancelled: false, checkpoints_created: 0 } },
		});
		await timeout(0);
		controller.applyConfig({ config: {} });
		store.patch({ permissionMode: 'acceptEdits', toolSettings: { builtin_run_terminal_command: 'allowedWithPermission' } });
		store.setInput('/autonomous fix boot panic');
		await controller.submit();
		const run = posted.find(message => message.messageType === 'brain/runAutonomousLoop');
		assert.ok(run, 'core loop started');
		assert.deepStrictEqual((run.data as { goal: string; permissionMode: string }).goal, 'fix boot panic');
		assert.strictEqual((run.data as { permissionMode: string }).permissionMode, 'acceptEdits');
		assert.ok(!posted.some(message => message.messageType === 'llm/streamChat'), 'no legacy slash stream');
		const last = store.state.history[store.state.history.length - 1];
		assert.strictEqual(last.role, 'assistant');
		assert.strictEqual(last.content, 'Fixed the panic.');

		store.patch({
			autonomous: { status: 'running', iteration: 1, max: 0 },
			history: [...store.state.history.slice(0, -1), { ...last, toolCalls: [{ id: 'auto-1', name: 'builtin_run_terminal_command', arguments: '{}', status: 'generated' }] }],
		});
		await controller.approveTool('auto-1', true);
		controller.denyTool('auto-1');
		const resolved = posted.filter(message => message.messageType === 'brain/resolveAutonomousTool').map(message => message.data as { callId: string; allow: boolean; always?: boolean });
		assert.deepStrictEqual(resolved.map(item => [item.callId, item.allow, item.always]), [['auto-1', true, true], ['auto-1', false, undefined]]);
		assert.ok(!posted.some(message => message.messageType === 'tools/call'));
	});

	test('A-17 /autonomous without a goal shows the usage error', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		controller.applyConfig({ config: {} });
		store.setInput('/autonomous');
		await controller.submit();
		assert.ok(!posted.some(message => message.messageType === 'brain/runAutonomousLoop'));
		assert.ok(JSON.stringify(store.state.streamError).includes('Usage: /autonomous <goal description>'));
	});

	test('S-01 S-02 sessions are scoped to the workspace and the last active session reopens', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const replies = {
			'config/getSerializedProfileInfo': { config: {} },
			getWorkspaceDirs: ['file:///repo'],
			'history/list': [{ sessionId: 'newest', title: 'Newest' }, { sessionId: 'older', title: 'Older' }],
			'history/load': { sessionId: 'older', title: 'Older', history: [{ role: 'user', content: 'hi' }] },
		};
		const first = createHarness({ replies, storage });
		await timeout(0);
		const list = first.posted.find(message => message.messageType === 'history/list');
		assert.deepStrictEqual(list?.data, { workspaceDirectory: 'file:///repo' });
		assert.deepStrictEqual((first.posted.find(message => message.messageType === 'history/load')?.data as { id: string }).id, 'newest');
		await first.controller.loadSession('older');
		await first.controller.saveCurrentSession();
		const save = first.posted.find(message => message.messageType === 'history/save');
		assert.strictEqual((save?.data as { workspaceDirectory: string }).workspaceDirectory, 'file:///repo');
		first.store.patch({ permissionMode: 'acceptEdits', toolSettings: { builtin_edit_file: 'disabled' } });

		const second = createHarness({ replies, storage });
		await timeout(0);
		const loads = second.posted.filter(message => message.messageType === 'history/load').map(message => (message.data as { id: string }).id);
		assert.deepStrictEqual(loads, ['older']);
		assert.strictEqual(second.store.state.permissionMode, 'acceptEdits');
		assert.deepStrictEqual(second.store.state.toolSettings, { builtin_edit_file: 'disabled' });

		second.store.newSession();
		const third = createHarness({ replies, storage });
		await timeout(0);
		assert.ok(!third.posted.some(message => message.messageType === 'history/load'), 'an empty New Chat is kept');
	});

	test('S-09 deleting the current session loads the latest remaining one without re-saving it', async () => {
		const { controller, store, posted } = createHarness({
			replies: { 'history/load': { sessionId: 'b', title: 'B', history: [{ role: 'user', content: 'hi' }] } },
		});
		await timeout(0);
		store.patch({
			sessionId: 'a',
			history: [{ id: 'u', role: 'user', content: 'doomed' }],
			historySessions: [{ id: 'a', title: 'A', date: '' }, { id: 'b', title: 'B', date: '' }],
		});
		await controller.deleteSessions(['a']);
		assert.strictEqual(store.state.sessionId, 'b');
		assert.ok(!posted.some(message => message.messageType === 'history/save'));
	});

	test('History editor delete of the current chat starts a new chat and stays on the list', async () => {
		const harness = createHarness({
			lock: KnoxGuiRoute.History,
			activeChatSessionId: 'a',
		});
		const { controller, store, posted, notified } = harness;
		await timeout(0);
		store.patch({
			sessionId: 'a',
			historySessions: [{ id: 'a', title: 'A', date: '' }, { id: 'b', title: 'B', date: '' }],
			historySelected: ['a'],
			historyConfirmDelete: true,
		});
		posted.length = 0;
		await controller.deleteSessions(['a']);
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		assert.deepStrictEqual(store.state.historySessions.map(session => session.id), ['b']);
		assert.strictEqual(store.state.sessionId, '');
		assert.strictEqual(harness.openChatCalls, 1);
		assert.ok(notified.some(message => message.messageType === 'newSession'));
		assert.ok(posted.some(message => message.messageType === 'history/delete'));
		assert.ok(!posted.some(message => message.messageType === 'history/load'));
	});

	test('S-09 bulk delete from the history overlay stays on the list', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			overlay: 'history',
			sessionId: 'a',
			history: [{ id: 'u', role: 'user', content: 'doomed' }],
			historySessions: [{ id: 'a', title: 'A', date: '' }, { id: 'b', title: 'B', date: '' }, { id: 'c', title: 'C', date: '' }],
			historySelectionMode: true,
			historySelected: ['a', 'c'],
		});
		await controller.deleteSessions(['a', 'c']);
		assert.strictEqual(store.state.overlay, 'history');
		assert.deepStrictEqual(store.state.historySessions.map(session => session.id), ['b']);
		assert.notStrictEqual(store.state.sessionId, 'a');
		assert.deepStrictEqual(store.state.history, []);
		assert.ok(posted.filter(message => message.messageType === 'history/delete').length >= 2);
		assert.ok(!posted.some(message => message.messageType === 'history/load'));
	});

	test('A-26 mode switch is ignored while streaming; entering edit saves and opens a new session', async () => {
		const { controller, store, posted } = createHarness({ replies: { 'history/save': {} } });
		await timeout(0);
		store.patch({ mode: 'agent', isStreaming: true });
		controller.setMode('edit');
		assert.strictEqual(store.state.mode, 'agent');
		store.patch({ isStreaming: false, sessionId: 'old', history: [{ id: 'u', role: 'user', content: 'hi' }] });
		controller.setMode('edit');
		await timeout(0);
		assert.strictEqual(store.state.mode, 'edit');
		assert.notStrictEqual(store.state.sessionId, 'old');
		assert.deepStrictEqual(store.state.history, []);
		assert.ok(posted.some(message => message.messageType === 'history/save' && (message.data as { sessionId?: string }).sessionId === 'old'));
		assert.ok(!posted.some(message => message.messageType === 'chatDescriber/describe'));
	});

	test('I-20 Shift+Tab cycle records a soul event and re-syncs pending tools', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({ mode: 'agent', permissionMode: 'fullAuto' });
		controller.cyclePermissionMode();
		assert.strictEqual(store.state.permissionMode, 'acceptEdits');
		const soul = posted.find(message => message.messageType === 'brain/recordSoulEvent');
		assert.strictEqual((soul?.data as { policy?: string; summary?: string }).policy, 'ask');
		assert.strictEqual((soul?.data as { summary?: string }).summary, 'Permission mode → acceptEdits');
	});

	test('I-01 input history persists per mode across controllers', async () => {
		const storage = disposables.add(new InMemoryStorageService());
		const first = createHarness({ storage });
		await timeout(0);
		first.controller.saveInputHistory('chat', [inputDocFromPlainText('remember me')]);
		const second = createHarness({ storage });
		await timeout(0);
		assert.deepStrictEqual(second.controller.loadInputHistory('chat').entries, [inputDocFromPlainText('remember me')]);
		assert.deepStrictEqual(second.controller.loadInputHistory('edit').entries, []);
	});

	function sharedLoopHarness(events: (sessionId: string) => unknown[], replies?: Record<string, unknown>, result: unknown = { stoppedReason: 'completed', steps: 1, summary: 'done' }) {
		const refs: { ctl?: KnoxGuiController } = {};
		const harness = createHarness({
			replies: { ...replies },
			respond: message => {
				if (message.messageType !== 'knox/runChatTurn') {
					return undefined;
				}
				const sessionId = (message.data as { sessionId: string }).sessionId;
				const runId = (message.data as { runId?: string }).runId;
				for (const event of events(sessionId)) {
					refs.ctl!.enqueueChatTurnEvent({ sessionId, runId, event });
				}
				return { content: result };
			},
		});
		refs.ctl = harness.controller;
		return harness;
	}

	test('P0.2 Agent submit requests auto-context and attaches returned files', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'context/getAutoContext': [{
					name: 'stream.ts',
					content: 'export async function gatherContext',
					uri: { type: 'file', value: '/repo/stream.ts' },
				}],
			},
		});
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('fix gatherContext submit path');
		await controller.submit();
		await timeout(0);
		const auto = posted.find(message => message.messageType === 'context/getAutoContext');
		assert.ok(auto, 'Agent submit calls context/getAutoContext');
		assert.strictEqual((auto?.data as { message?: string }).message, 'fix gatherContext submit path');
		const user = store.state.history.find(item => item.role === 'user');
		assert.ok(user?.contextItems?.some(item => item.uri === '/repo/stream.ts' || item.name === 'stream.ts'));
	});

	test('P3.1 Run in background posts agent/jobs start', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'agent/jobs': {
					ok: true,
					jobs: [{ id: 'bg:abc', kind: 'bg', title: 'fix tests', status: 'running' }],
				},
			},
		});
		await timeout(0);
		posted.length = 0;
		store.setInput('fix tests in a worktree');
		await controller.startBackgroundJob();
		await timeout(0);
		const start = posted.find(message => message.messageType === 'agent/jobs');
		assert.ok(start, 'composer Run in background calls agent/jobs');
		const data = start?.data as { action?: string; task?: string };
		assert.strictEqual(data.action, 'start');
		assert.strictEqual(data.task, 'fix tests in a worktree');
		assert.strictEqual(store.state.jobsPanelOpen, true);
		assert.ok(store.state.backgroundJobs.some(job => job.id === 'bg:abc' && job.kind === 'bg'));
	});

	test('P0.2 Edit mode does not request auto-context', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			mode: 'edit',
			codeToEdit: [{ filepath: 'a.ts', contents: 'x', range: { start: { line: 0, character: 0 }, end: { line: 1, character: 0 } } }],
		});
		store.setInput('fix this');
		await controller.submit();
		await timeout(0);
		assert.ok(!posted.some(message => message.messageType === 'context/getAutoContext'));
	});

	test('P0.4 shared loop: plan hold chips the last assistant and opens the next card', async () => {
		const { controller, store } = sharedLoopHarness(() => [
			{ type: 'chunk', chunk: { role: 'assistant', content: 'Cargo.toml is next.' } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'Cargo.toml is next.' }, toolCalls: [] },
			{ type: 'hold', kind: 'plan', remaining: 2 },
			{ type: 'chunk', chunk: { role: 'assistant', content: 'Working the remaining steps.' } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'Working the remaining steps.' }, toolCalls: [] },
			{ type: 'done', stoppedReason: 'completed', steps: 1, summary: 'Working the remaining steps.' },
		]);
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('build snake');
		await controller.submit();
		await timeout(0);
		const assistants = store.state.history.filter(item => item.role === 'assistant');
		assert.ok(assistants.some(item => item.hold?.kind === 'plan' && item.hold.remaining === 2));
		assert.strictEqual(assistants.at(-1)?.content, 'Working the remaining steps.');
	});

	test('P0.4 shared loop: oracle hold chips the last assistant and opens the next card', async () => {
		const { controller, store } = sharedLoopHarness(() => [
			{ type: 'chunk', chunk: { role: 'assistant', content: 'Looks good.' } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'Looks good.' }, toolCalls: [] },
			{ type: 'hold', kind: 'oracle', errors: 2 },
			{ type: 'chunk', chunk: { role: 'assistant', content: 'Fixing the remaining errors.' } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'Fixing the remaining errors.' }, toolCalls: [] },
			{ type: 'done', stoppedReason: 'completed', steps: 1, summary: 'Fixing the remaining errors.' },
		]);
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('fix tests');
		await controller.submit();
		await timeout(0);
		const assistants = store.state.history.filter(item => item.role === 'assistant');
		assert.ok(assistants.some(item => item.hold?.kind === 'oracle' && item.hold.errors === 2));
		assert.strictEqual(assistants.at(-1)?.content, 'Fixing the remaining errors.');
		assert.ok(!assistants.at(-1)?.hold);
	});

	test('K-010 shared loop: events render streaming, tool cards and the next round; no llm/streamChat or tools/call', async () => {
		const call = { id: 'c1', name: 'builtin_read_file', args: { filepath: 'a.ts' }, rawArguments: '{"filepath":"a.ts"}' };
		const out = [{ name: 'f', description: 'ok', content: 'file body' }];
		const { controller, store, posted } = sharedLoopHarness(() => [
			{ type: 'chunk', chunk: { role: 'assistant', content: 'Reading a.ts', toolCalls: [{ index: 0, id: 'c1', type: 'function', function: { name: 'builtin_read_file', arguments: '{"filepath":"a.ts"}' } }] } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'Reading a.ts' }, toolCalls: [call] },
			{ type: 'tool_start', callId: 'c1', name: 'builtin_read_file', args: call.args },
			{ type: 'tool_end', callId: 'c1', name: 'builtin_read_file', ok: true, output: out },
			{ type: 'step', step: { toolCalls: [call], results: [{ ok: true, output: out }] } },
			{ type: 'chunk', chunk: { role: 'assistant', content: 'It has a body.' } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'It has a body.' }, toolCalls: [] },
			{ type: 'done', stoppedReason: 'completed', steps: 1, summary: 'It has a body.' },
		]);
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('read a.ts');
		await controller.submit();
		await timeout(0);

		const run = posted.find(message => message.messageType === 'knox/runChatTurn');
		assert.ok(run, 'the whole turn is one host request');
		assert.ok(!posted.some(message => message.messageType === 'llm/streamChat' || message.messageType === 'tools/call'));
		const tool = controller.findTool('c1');
		assert.strictEqual(tool?.status, 'done');
		assert.strictEqual(tool?.output, 'file body');
		const last = store.state.history[store.state.history.length - 1];
		assert.strictEqual(last.role, 'assistant');
		assert.strictEqual(last.content, 'It has a body.');
		assert.strictEqual(posted.filter(message => message.messageType === 'knox/finishTurn').length, 1);
		assert.strictEqual(store.state.isStreaming, false);
		assert.strictEqual(controller.sharedTurn, undefined);
		assert.strictEqual(store.state.toolLoopSteps, 1);
	});

	test('K-010 shared loop: a retry discards the failed attempt, a denied call settles from the step result', async () => {
		const call = { id: 'c2', name: 'builtin_run_terminal_command', args: { command: 'rm -rf x' }, rawArguments: '{"command":"rm -rf x"}' };
		const denied = [{ name: 'Agent', description: 'permission-denied', content: 'Blocked: this tool was not approved.' }];
		const { controller, store } = sharedLoopHarness(() => [
			{ type: 'chunk', chunk: { role: 'assistant', content: 'partial that will be dropped' } },
			{ type: 'retry', retry: { attempt: 2, maxAttempts: 4, delayMs: 1, error: 'overloaded', usingFallback: false, discardedPartial: true } },
			{ type: 'chunk', chunk: { role: 'assistant', content: 'Running it.', toolCalls: [{ index: 0, id: 'c2', type: 'function', function: { name: 'builtin_run_terminal_command', arguments: '{"command":"rm -rf x"}' } }] } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'Running it.' }, toolCalls: [call] },
			{ type: 'tool_ask', callId: 'c2', name: 'builtin_run_terminal_command', args: call.args },
			{ type: 'step', step: { toolCalls: [call], results: [{ ok: false, error: 'permission_denied', output: denied }] } },
			{ type: 'done', stoppedReason: 'completed', steps: 1, summary: '' },
		]);
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('clean up');
		await controller.submit();
		await timeout(0);
		const text = store.state.history.filter(item => item.role === 'assistant').map(item => item.content).join('|');
		assert.ok(!text.includes('partial that will be dropped'));
		assert.strictEqual(controller.findTool('c2')?.status, 'done');
		assert.ok(controller.findTool('c2')?.output?.includes('not approved'));
	});

	test('K-010 shared loop: a stream retry shows "retrying (2/4)" until output resumes or the turn ends', async () => {
		const { controller, store } = sharedLoopHarness(() => [
			{ type: 'retry', retry: { attempt: 2, maxAttempts: 4, delayMs: 1, error: 'overloaded', usingFallback: true, discardedPartial: false } },
			{ type: 'chunk', chunk: { role: 'assistant', content: 'ok' } },
			{ type: 'assistant', assistant: { role: 'assistant', content: 'ok' }, toolCalls: [] },
			{ type: 'done', stoppedReason: 'completed', steps: 0, summary: '' },
		]);
		const seen: unknown[] = [];
		const patch = store.patch.bind(store);
		store.patch = (partial: Parameters<typeof patch>[0]) => {
			if ('streamRetry' in partial) {
				seen.push(partial.streamRetry);
			}
			return patch(partial);
		};
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('hi');
		await controller.submit();
		await timeout(0);
		assert.deepStrictEqual(seen[0], { attempt: 2, maxAttempts: 4, usingFallback: true });
		assert.strictEqual(seen[1], undefined);
		assert.strictEqual(store.state.streamRetry, undefined);
	});

	test('K-010 shared loop: tool_ask marks the generated call awaitingApproval', async () => {
		const call = { id: 'c2', name: 'builtin_run_terminal_command', args: { command: 'node --check script.js' }, rawArguments: '{"command":"node --check script.js"}' };
		const { controller, store } = sharedLoopHarness(() => [
			{ type: 'assistant', assistant: { role: 'assistant', content: '' }, toolCalls: [call] },
			{ type: 'tool_ask', callId: 'c2', name: 'builtin_run_terminal_command', args: call.args },
			{ type: 'done', stoppedReason: 'completed', steps: 1, summary: '' },
		]);
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true, permissionMode: 'fullAuto' });
		store.setInput('check the script');
		await controller.submit();
		await timeout(0);
		assert.strictEqual(controller.findTool('c2')?.status, 'generated');
		assert.strictEqual(controller.findTool('c2')?.awaitingApproval, true);
		controller.cancel();
	});

	test('K-010 shared loop: approve and deny answer the host wait instead of running the tool', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		controller.sharedTurn = { sessionId: 's1', runId: 's1-run', acc: { content: '', thinking: '', inThinkTag: false }, toolCalls: [], awaitingUser: false };
		store.patch({
			sessionId: 's1',
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{
					id: 'a', role: 'assistant', content: '', toolCalls: [
						{ id: 'p1', name: 'builtin_run_terminal_command', arguments: '{}', status: 'generated' },
						{ id: 'p2', name: 'builtin_run_terminal_command', arguments: '{}', status: 'generated' },
					]
				},
			],
		});
		await controller.approveTool('p1', true);
		controller.denyTool('p2');
		const resolved = posted.filter(message => message.messageType === 'brain/resolveAutonomousTool').map(message => message.data as { callId: string; allow: boolean; always?: boolean });
		assert.deepStrictEqual(resolved.map(item => [item.callId, item.allow, item.always]), [['p1', true, true], ['p2', false, undefined]]);
		assert.ok(!posted.some(message => message.messageType === 'tools/call'));
		assert.strictEqual(controller.findTool('p2')?.status, 'done');
		controller.cancel();
		assert.ok(posted.some(message => message.messageType === 'knox/cancelChatTurn'));
	});

	test('live stream updates restore isStreaming so Cancel stays available', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		store.patch({
			isStreaming: false,
			history: [{ id: 'a', role: 'assistant', content: '', thinking: 'plan' }],
		});
		controller.streamCoalescer.enqueue({
			content: '',
			toolCalls: [],
			thinking: 'plan more',
			thinkingMeta: { active: true },
		});
		controller.streamCoalescer.flush();
		assert.strictEqual(store.state.isStreaming, true);
		assert.strictEqual(store.state.history.at(-1)?.thinking, 'plan more');
		assert.strictEqual(store.state.history.at(-1)?.thinkingActive, true);
	});

	test('setInactive does not drop Cancel while a turn is in flight', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		controller.turnActive = true;
		store.patch({ isStreaming: true });
		await controller.handleInbound('setInactive', undefined, 'inactive-1');
		assert.strictEqual(store.state.isStreaming, true);
		controller.turnActive = false;
		await controller.handleInbound('setInactive', undefined, 'inactive-2');
		assert.strictEqual(store.state.isStreaming, false);
	});

	test('K-010 shared loop: a turn that stops at ask_user stays open for the answer', async () => {
		const call = { id: 'q1', name: 'builtin_ask_user', args: { questions: [{ id: 'which', prompt: 'Which file?', options: [{ id: 'a', label: 'a.ts' }] }] }, rawArguments: '{"questions":[{"id":"which","prompt":"Which file?","options":[{"id":"a","label":"a.ts"}]}]}' };
		const { controller, store, posted } = sharedLoopHarness(() => [
			{ type: 'assistant', assistant: { role: 'assistant', content: '' }, toolCalls: [call] },
			{ type: 'tool_ask', callId: 'q1', name: 'builtin_ask_user', args: call.args, awaitsUser: true },
			{ type: 'step', step: { toolCalls: [call], results: [{ ok: false, error: 'cancelled', output: [] }] } },
			{ type: 'done', stoppedReason: 'aborted', steps: 1, summary: 'Aborted mid-tool.' },
		], undefined, { stoppedReason: 'aborted', steps: 1, summary: 'Aborted mid-tool.' });
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('do the thing');
		await controller.submit();
		await timeout(0);
		assert.strictEqual(controller.findTool('q1')?.status, 'generated', 'the question card waits for the user');
		assert.ok(!posted.some(message => message.messageType === 'knox/finishTurn'), 'the turn is not finished yet');
		assert.strictEqual(store.state.isStreaming, false);
	});

	test('K-010 shared loop: runId is sent and events from another run are ignored', async () => {
		const refs: { ctl?: KnoxGuiController } = {};
		const { controller, store, posted } = createHarness({
			respond: message => {
				if (message.messageType !== 'knox/runChatTurn') {
					return undefined;
				}
				const data = message.data as { sessionId: string; runId: string };
				refs.ctl!.enqueueChatTurnEvent({
					sessionId: data.sessionId,
					runId: 'stale-run',
					event: { type: 'chunk', chunk: { role: 'assistant', content: 'LEAKED' } },
				});
				refs.ctl!.enqueueChatTurnEvent({
					sessionId: data.sessionId,
					runId: data.runId,
					event: { type: 'chunk', chunk: { role: 'assistant', content: 'ok' } },
				});
				refs.ctl!.enqueueChatTurnEvent({
					sessionId: data.sessionId,
					runId: data.runId,
					event: { type: 'assistant', assistant: { role: 'assistant', content: 'ok' }, toolCalls: [] },
				});
				refs.ctl!.enqueueChatTurnEvent({
					sessionId: data.sessionId,
					runId: data.runId,
					event: { type: 'done', stoppedReason: 'completed', steps: 0, summary: 'ok' },
				});
				return { content: { stoppedReason: 'completed', steps: 0, summary: 'ok' } };
			},
		});
		refs.ctl = controller;
		await timeout(0);
		store.patch({ mode: 'agent', toolsSupported: true });
		store.setInput('go');
		await controller.submit();
		await timeout(0);
		const run = posted.find(message => message.messageType === 'knox/runChatTurn');
		const runId = (run?.data as { runId?: string } | undefined)?.runId;
		assert.ok(typeof runId === 'string' && runId.length > 0);
		const last = store.state.history.filter(item => item.role === 'assistant').at(-1);
		assert.strictEqual(last?.content, 'ok');
		assert.ok(!store.state.history.some(item => String(item.content).includes('LEAKED')));
		assert.ok(!posted.some(message => message.messageType === 'knox/hydrateAssistant'));
	});

	test('K-010 shared loop: a failed chatTurnEvent surfaces streamError', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		controller.sharedTurn = {
			sessionId: store.state.sessionId,
			runId: 'r1',
			acc: { content: '', thinking: '', inThinkTag: false },
			toolCalls: [],
			awaitingUser: false,
		};
		controller.saveCurrentSession = async () => {
			throw new Error('disk full');
		};
		controller.enqueueChatTurnEvent({
			sessionId: store.state.sessionId,
			runId: 'r1',
			event: { type: 'step', step: { toolCalls: [], results: [] } },
		});
		await controller.sharedTurnQueue;
		assert.ok(store.state.streamError);
	});

	test('plain rounds ask the host for messages and send no tools (tools run on the shared loop)', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'knox/buildAgentRequest': { messages: [{ role: 'system', content: 'sys' }, { role: 'user', content: 'hi' }], tools: [] },
			},
		});
		await timeout(0);
		store.patch({ toolsSupported: false });
		store.setInput('hi');
		await controller.submit();
		await timeout(0);
		const build = posted.find(message => message.messageType === 'knox/buildAgentRequest');
		assert.ok(build);
		assert.strictEqual((build.data as { includeTools: boolean }).includeTools, false);
		const stream = posted.find(message => message.messageType === 'llm/streamChat');
		const data = stream?.data as { messages: unknown[]; completionOptions: { tools?: unknown[] } };
		assert.deepStrictEqual(data.messages, [{ role: 'system', content: 'sys' }, { role: 'user', content: 'hi' }]);
		assert.strictEqual(data.completionOptions.tools, undefined);
	});

	test('KN-374 loadMentions always includes KN-300 default @ providers', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.loadMentions('');
		const titles = store.state.suggestItems.filter(item => item.itemType === 'contextProvider').map(item => item.id);
		assert.deepStrictEqual(titles, [...DEFAULT_MENTION_PROVIDER_TITLES]);
		assert.strictEqual(store.state.mentionOpen, true);
		store.patch({ mode: 'edit' });
		await controller.loadMentions('');
		const editTitles = store.state.suggestItems.filter(item => item.itemType === 'contextProvider').map(item => item.id);
		assert.ok(editTitles.includes('file'));
		assert.ok(editTitles.includes('problems'));
		assert.ok(editTitles.includes('terminal'));
		assert.ok(editTitles.includes('memory'));
		assert.ok(!editTitles.includes('diff'));
		assert.ok(!editTitles.includes('repo-map'));
	});

	test('KN-374 loadSlash lists KN-304 builtins plus YAML prompts', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		await controller.loadSlash('');
		assert.deepStrictEqual(
			store.state.suggestItems.filter(item => item.itemType === 'slashCommand').map(item => item.id.replace(/^\//, '')),
			SLASH_BUILTINS.map(cmd => cmd.name),
		);
		controller.applyConfig({
			config: {
				slashCommands: [{ name: 'ship', description: 'Ship it', prompt: 'Ship {{{ input }}}' }],
			},
		});
		await controller.loadSlash('');
		assert.ok(store.state.suggestItems.some(item => item.id === '/ship' && item.slashSource === 'prompt'));
		assert.ok(store.state.suggestItems.some(item => item.id === '/commit' && item.slashSource === 'builtin'));
		await controller.loadSlash('shi');
		assert.ok(store.state.suggestItems.some(item => item.id === '/ship' && item.slashSource === 'prompt'));
	});

	test('KN-374 submit sends KN-304 builtins as legacySlash and expands YAML prompts', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.setInput('/commit');
		await controller.submit();
		await timeout(0);
		const commit = posted.find(message => message.messageType === 'llm/streamChat');
		assert.ok(commit);
		const legacy = (commit.data as { legacySlashCommandData?: { command?: { name: string }; input?: string; historyIndex?: number; contextItems?: unknown[]; selectedCode?: unknown[] } }).legacySlashCommandData;
		assert.strictEqual(legacy?.command?.name, 'commit');
		assert.strictEqual(legacy?.input, '/commit');
		assert.strictEqual(legacy?.historyIndex, 0);
		assert.deepStrictEqual(legacy?.contextItems, []);
		assert.deepStrictEqual(legacy?.selectedCode, []);

		posted.length = 0;
		controller.applyConfig({
			config: {
				slashCommands: [{ name: 'ship', description: 'Ship it', prompt: 'Ship {{{ input }}}' }],
			},
		});
		store.setInput('/ship the feature');
		await controller.submit();
		await timeout(0);
		const users = store.state.history.filter(item => item.role === 'user');
		assert.strictEqual(users.at(-1)?.content, 'Ship the feature');
		// A YAML prompt is an ordinary agent turn: it runs on the shared loop, not the legacy slash stream.
		assert.ok(posted.find(message => message.messageType === 'knox/runChatTurn'));
		assert.ok(!posted.some(message => message.messageType === 'llm/streamChat'));
	});

	test('KN-374 applyConfig hydrates KN-300 defaults and dropped files become mention chips', async () => {
		const { controller, store } = createHarness();
		await timeout(0);
		controller.applyConfig({
			config: {
				contextProviders: [{ title: 'clipboard', displayTitle: 'Clipboard' }],
				slashCommands: [{ name: 'ship', description: 'Ship', prompt: 'go' }],
			},
		});
		assert.deepStrictEqual(store.state.contextProviders.map(provider => provider.title), [
			'file', 'diff', 'problems', 'repo-map', 'terminal', 'memory', 'recipe', 'clipboard',
		]);
		assert.ok(store.state.slashCommands.some(cmd => cmd.name === 'ship'));
		assert.ok(store.state.slashCommands.some(cmd => cmd.name === 'autonomous'));
		controller.mentionDroppedFile('/tmp/app.ts');
		assert.strictEqual(store.state.inputDoc[0].type, 'paragraph');
		assert.ok(store.state.input.includes('@app.ts'));
	});

	test('KN-375 overlay calls KN-320–330 restore preview, dashboard, analysis, and branch messages', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				previewRestore: {
					success: true,
					preview: {
						checkpointId: 'cp-1',
						description: 'head',
						modified: 1,
						added: 0,
						deleted: 0,
						writePaths: ['a.ts'],
						extraPaths: [],
						skippedFiles: [],
						files: [{ relativePath: 'a.ts', action: 'overwrite', additions: 1, deletions: 1, hunkCount: 1 }],
					},
				},
				computeCheckpointDiff: {
					success: true,
					diff: {
						oldCheckpoint: { id: 'workspace', description: '', created: '' },
						newCheckpoint: { id: 'cp-1', description: 'head', created: '2026-09-26T00:00:00.000Z' },
						files: [{ relativePath: 'a.ts', oldContent: 'const foo = 1', newContent: 'const bar = 1' }],
					},
				},
				getPerformanceDashboard: {
					success: true,
					data: {
						summary: { totalCheckpointsCreated: 2, totalRestorations: 0, restorationSuccessRate: 0, avgCreationTimeMs: 8, totalAiSessions: 1, avgChangesPerSession: 2, totalRollbacks: 0 },
						currentStorage: { totalBytes: 1024, checkpointCount: 2 },
						storageHistory: [],
						creationFrequency: [],
						restorationEvents: [],
						aiSessionMetrics: [],
					},
				},
				analyzeCheckpoint: {
					success: true,
					analysis: {
						checkpointId: 'cp-1',
						generatedDescription: 'touched a.ts',
						riskAssessment: { level: 'Low', score: 1, factors: [], recommendations: [] },
						impactAnalysis: { affectedFeatures: [], affectedLayers: [], scope: 'Isolated' },
					},
				},
				suggestCheckpointGroups: {
					success: true,
					groups: [{ groupName: 'session s1', kind: 'session', rationale: 'same session', confidence: 0.9, checkpointIds: ['cp-1'] }],
				},
				createCheckpointBranch: { success: true, id: 'br-feat', branch: { id: 'br-feat' } },
				switchCheckpointBranch: { success: true },
				checkoutCheckpoint: { success: true, detached: true },
				cherryPickCheckpoint: { success: true, conflicts: [] },
				revertCheckpoint: { success: true, conflicts: [] },
			},
		});
		await timeout(0);
		store.patch({
			checkpoints: [{
				id: 'cp-1',
				description: 'head',
				created: '2026-09-26T00:00:00.000Z',
				kind: 'manual',
				tags: [],
				shortId: 'cp-1',
				pinned: false,
				changedPaths: ['a.ts'],
				parents: [],
				fileChanges: { added: 0, modified: 1, deleted: 0 },
			}],
		});

		await controller.openRestorePreview('cp-1');
		assert.strictEqual(store.state.checkpointDialog, 'restore');
		assert.deepStrictEqual(store.state.checkpointRestoreSelected, ['a.ts']);
		assert.ok(posted.some(message => message.messageType === 'previewRestore' && (message.data as { checkpointId?: string }).checkpointId === 'cp-1'));

		await controller.toggleRestoreDiff();
		assert.ok(store.state.checkpointRestoreShowDiff);
		assert.ok(store.state.checkpointRestoreDiff?.files.some(file => file.relativePath === 'a.ts'));
		assert.ok(posted.some(message => {
			const data = message.data as { checkpointId?: string; compareToWorkspace?: boolean };
			return message.messageType === 'computeCheckpointDiff' && data.checkpointId === 'cp-1' && data.compareToWorkspace === true;
		}));

		await controller.loadCheckpointDashboard();
		assert.strictEqual(store.state.checkpointDashboard?.summary.totalCheckpointsCreated, 2);
		assert.ok(posted.some(message => message.messageType === 'getPerformanceDashboard' && (message.data as { historyDays?: number }).historyDays === 30));

		controller.setCheckpointTab('analysis');
		for (let i = 0; i < 10 && !store.state.checkpointAnalysis; i++) {
			await timeout(0);
		}
		assert.strictEqual(store.state.checkpointView, 'analysis');
		assert.strictEqual(store.state.checkpointAnalysis?.generatedDescription, 'touched a.ts');
		assert.strictEqual(store.state.checkpointAnalysisGroups[0]?.groupName, 'session s1');
		assert.ok(posted.some(message => message.messageType === 'analyzeCheckpoint' && (message.data as { checkpointId?: string }).checkpointId === 'cp-1'));
		assert.ok(posted.some(message => message.messageType === 'suggestCheckpointGroups' && (message.data as { limit?: number }).limit === 50));

		const branchId = await controller.createCheckpointBranch('feat', 'cp-1');
		assert.strictEqual(branchId, 'br-feat');
		assert.ok(posted.some(message => {
			const data = message.data as { name?: string; baseCheckpointId?: string };
			return message.messageType === 'createCheckpointBranch' && data.name === 'feat' && data.baseCheckpointId === 'cp-1';
		}));

		await controller.switchCheckpointBranch('br-feat');
		assert.ok(posted.some(message => message.messageType === 'switchCheckpointBranch' && (message.data as { branchId?: string }).branchId === 'br-feat'));

		await controller.checkoutCheckpoint('cp-1');
		assert.ok(posted.some(message => message.messageType === 'checkoutCheckpoint' && (message.data as { checkpointId?: string }).checkpointId === 'cp-1'));

		await controller.cherryPickCheckpoint('cp-1');
		assert.ok(posted.some(message => message.messageType === 'cherryPickCheckpoint' && (message.data as { checkpointId?: string }).checkpointId === 'cp-1'));

		await controller.revertCheckpointNode('cp-1');
		assert.ok(posted.some(message => message.messageType === 'revertCheckpoint' && (message.data as { checkpointId?: string }).checkpointId === 'cp-1'));
	});

	test('Restore extras stay optional and a failed restore stays visible', () => runWithFakedTimers({ useFakeTimers: true }, async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				previewRestore: {
					success: true,
					preview: {
						checkpointId: 'cp-1',
						description: 'head',
						modified: 1,
						added: 0,
						deleted: 1,
						writePaths: ['a.ts'],
						extraPaths: ['extra.ts'],
						skippedFiles: [],
						files: [
							{ relativePath: 'a.ts', action: 'overwrite', additions: 1, deletions: 1, hunkCount: 1 },
							{ relativePath: 'extra.ts', action: 'delete', additions: 0, deletions: 1, hunkCount: 1 },
						],
					},
				},
				restoreCheckpointFiles: { success: true, restoredFiles: ['a.ts'], failedFiles: [] },
				restoreCheckpoint: { success: false, message: 'disk full' },
			},
		});
		await controller.openRestorePreview('cp-1');
		assert.deepStrictEqual(store.state.checkpointRestoreSelected, ['a.ts']);
		assert.strictEqual(store.state.checkpointRestoreDeleteExtras, false);

		await controller.restoreSelectedFiles();
		const writesOnly = posted.find(message => message.messageType === 'restoreCheckpointFiles');
		assert.deepStrictEqual((writesOnly?.data as { relativePaths?: string[] }).relativePaths, ['a.ts']);

		store.patch({
			checkpointDialog: 'restore',
			checkpointRestoreId: 'cp-1',
			checkpointRestoring: false,
			checkpointRestoreMemory: false,
		});
		controller.toggleRestorePath('extra.ts', true);
		assert.deepStrictEqual(store.state.checkpointRestoreSelected, ['a.ts', 'extra.ts']);
		await controller.restoreSelectedFiles();
		const withExtras = posted.filter(message => message.messageType === 'restoreCheckpointFiles').at(-1);
		assert.deepStrictEqual((withExtras?.data as { relativePaths?: string[] }).relativePaths, ['a.ts', 'extra.ts']);

		store.patch({
			checkpointDialog: 'restore',
			checkpointRestoreId: 'cp-1',
			checkpointRestoring: false,
			checkpointRestoreMemory: false,
			checkpointRestoreDeleteExtras: false,
		});
		await controller.restoreAllFiles();
		const restoreAll = posted.find(message => message.messageType === 'restoreCheckpoint');
		assert.deepStrictEqual(restoreAll?.data, { checkpointId: 'cp-1', rewindMemory: false, cleanupExtraFiles: false });
		assert.strictEqual(store.state.checkpointDialog, 'restore');
		assert.strictEqual(store.state.checkpointRestoreError, 'disk full');
		assert.ok(store.state.checkpointRestorePreview);

		store.patch({ checkpointRestoring: false, checkpointRestoreError: undefined, checkpointRestoreDeleteExtras: true });
		await controller.restoreAllFiles();
		const restoreAllExtras = posted.filter(message => message.messageType === 'restoreCheckpoint').at(-1);
		assert.deepStrictEqual(restoreAllExtras?.data, { checkpointId: 'cp-1', rewindMemory: false, cleanupExtraFiles: true });
		assert.strictEqual(store.state.checkpointDialog, 'restore');
		assert.strictEqual(store.state.checkpointRestoreError, 'disk full');
		await timeout(1600);
	}));

	test('KN-376 Memory panel calls KN-310–317 brain/* for all five tabs', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'brain/dashboard': {
					stats: { total_semantic: 4, total_episodic: 2, total_tags: 5, total_collections: 1, total_entities: 3 },
					health: { status: 'healthy' },
					healthScore: { overall: 91, grade: 'A' },
				},
				'brain/getEffectiveContext': {
					c_addr: 80,
					c_use: 12,
					w: 4096,
					memory_levels: [{ id: 'M1', name: 'Sensory', tokens: 4, ratio: 1, effective_tokens: 4 }],
				},
				'brain/getMetricsTrend': { avg_response_trend: 'stable', snapshots: [] },
				'brain/getPhaseStatus': { active_phase: 'working_memory', phase_counts: { working_memory: 2 }, cycle_invariant_met: true },
				'brain/getReviewDue': { items: [] },
				'brain/getEbbinghausStats': { review_due_count: 1, avg_retention: 0.8, config: { lambda: 0.05 } },
				'brain/searchMemories': { memories: [{ id: 7, title: 'auth cookie', category: 'insight', tier: 'hot', pinned: false, content: 'use httpOnly' }], total: 1, lastInject: { items: [{ id: 7, kind: 'semantic', title: 'auth cookie', reason: 'lexical: jwt' }] } },
				'brain/listSessions': { sessions: [{ id: 's1', title: 'Ship', message_count: 3, updated_at: '2026-09-26T00:00:00.000Z' }] },
				'brain/getSessionHistory': { session_id: 's1', episodic: [{ role: 'user', content: 'hi' }], semantic: [], token_estimate: 12, message_count: 1 },
				'brain/searchBacklogs': { result: { episodic: [], semantic: [{ id: 9, title: 'cookie', content: 'httpOnly', source_session_id: 's1' }] } },
				'brain/graphStats': { total_entities: 2, total_edges: 1, entity_types: { concept: 1, library: 1 }, max_entities: 5000, max_depth: 3 },
				'brain/listEntities': { entities: [{ id: 1, name: 'Auth', entity_type: 'concept', mention_count: 2 }], total: 1 },
				'brain/exploreGraph': { center: { id: 1, name: 'Auth', entity_type: 'concept' }, entities: [{ id: 1, name: 'Auth' }, { id: 2, name: 'JWT' }], edges: [{ id: 10, source_entity_id: 1, target_entity_id: 2, relationship: 'uses', weight: 1 }], depth_reached: 1, entity_depths: { 1: 0, 2: 1 } },
				'brain/getConfig': { config: { retrieval_threshold: 0.35, retrieval_top_k: 50, ebbinghaus_lambda: 0.05 } },
				'brain/updateConfig': { ok: true },
				'brain/consolidate': { result: { promoted: 1, demoted: 0, pruned: 0, merged: 0 } },
				'brain/deleteMemory': { success: true },
				'brain/pinMemory': { success: true },
				'brain/optimize': { message: 'ok' },
				'brain/heal': { results: [] },
				'brain/export': { data: '{"version":"knox-brain-v1"}', encrypted: false },
				'brain/import': { result: 'Import complete' },
			},
		});
		await timeout(0);

		await controller.loadMemoryOverview();
		assert.strictEqual(store.state.memoryDashboard?.totalSemantic, 4);
		assert.strictEqual(store.state.memoryDashboard?.totalTags, 5);
		assert.strictEqual(store.state.memoryEffectiveContext?.levels[0].id, 'M1');
		assert.strictEqual(store.state.memoryEbbinghausStats?.lambda, 0.05);
		assert.ok(posted.some(message => message.messageType === 'brain/dashboard'));
		assert.ok(posted.some(message => message.messageType === 'brain/getEbbinghausStats'));

		await controller.loadMemories(false);
		assert.strictEqual(store.state.memories[0]?.title, 'auth cookie');
		assert.strictEqual(store.state.memoryLastInject[0]?.reason, 'lexical: jwt');
		assert.ok(posted.some(message => message.messageType === 'brain/searchMemories'));

		await controller.loadMemorySessions();
		assert.strictEqual(store.state.memorySessions[0]?.id, 's1');
		await controller.loadMemorySessionHistory('s1');
		assert.strictEqual(store.state.memorySessionHistory?.episodic[0]?.content, 'hi');
		await controller.searchMemoryBacklogs('cookie');
		assert.strictEqual(store.state.memoryBacklogMatches[0]?.title, 'cookie');

		await controller.loadMemoryGraph(false);
		assert.strictEqual(store.state.memoryGraphEntities[0]?.name, 'Auth');
		await controller.exploreMemoryEntity(1);
		assert.strictEqual(store.state.memoryExplore?.centerName, 'Auth');
		assert.strictEqual(store.state.memoryExplore?.entityDepths?.['2'], 1);

		await controller.loadMemoryConfig();
		assert.strictEqual(store.state.memoryConfig.retrieval_threshold, 0.35);
		assert.strictEqual(store.state.memoryConfig.post_turn_min_chars, 80, 'DEFAULT_CONFIG fills fields the host omits');
		assert.strictEqual(store.state.memoryConfigLoading, false);
		controller.updateMemoryConfig('retrieval_top_k', 50);
		assert.ok(posted.some(message => message.messageType === 'brain/updateConfig' && (message.data as { key?: string }).key === 'retrieval_top_k'));
		await timeout(0);
		assert.strictEqual(store.state.memorySavedKey, 'retrieval_top_k');

		await controller.pinMemories(['7'], true);
		await controller.deleteMemories(['7']);
		await controller.consolidateMemory();
		assert.strictEqual(store.state.memoryActionMessage, 'memoryConsolidateResult');
		await controller.runMemoryMaintenance('consolidate');
		assert.deepStrictEqual(store.state.memorySettingsResult, { type: 'success', message: 'Consolidation complete: 1 promoted' });
		await controller.runMemoryMaintenance('optimize');
		assert.strictEqual(store.state.memorySettingsResult?.message, 'ok');
		await controller.runMemoryMaintenance('heal');
		assert.strictEqual(store.state.memorySettingsResult?.type, 'success');
		assert.strictEqual(await controller.exportMemory(), true);
		assert.ok(posted.some(message => message.messageType === 'copyText'));
		assert.match(store.state.memorySettingsResult?.message ?? '', /\(0\.0 KB\) · /);
		assert.strictEqual(store.state.memorySettingsAction, undefined);
		assert.strictEqual(await controller.importMemoryData('not json'), false);
		assert.strictEqual(store.state.memorySettingsResult?.type, 'error');
		assert.strictEqual(await controller.importMemoryData('{"version":"knox-brain-encrypted-v1"}'), false, 'encrypted backups need a password');
		assert.strictEqual(await controller.importMemoryData('{"version":"knox-brain-v1"}'), true);
		assert.strictEqual(store.state.memorySettingsResult?.message, 'Import complete');
	});

	test('T9 product memory settings, session delete, and use as context', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'knox/memoryBrainSettings': { enabled: true, workspaceEnabled: true },
				'knox/memoryBrainSettingsSet': { enabled: false, workspaceEnabled: true },
				'brain/updateConfig': { ok: true },
				'brain/useSessionAsContext': { ok: true, pinned: 2, workingMemory: 3 },
				'brain/listSessions': { sessions: [] },
			},
		});
		await controller.loadMemoryBrainSettings();
		assert.deepStrictEqual(store.state.memoryBrainSettings, { enabled: true, workspaceEnabled: true });
		await controller.setMemoryBrainSettings({ enabled: false });
		assert.strictEqual(store.state.memoryBrainSettings.enabled, false);
		assert.ok(posted.some(message => message.messageType === 'knox/memoryBrainSettingsSet' && (message.data as { enabled?: boolean }).enabled === false));

		store.patch({ memoryConfig: { eta_utility: 0.9, ebbinghaus_lambda: 0.9, retrieval_top_k: 50 } });
		await controller.resetMemoryExpertConfig();
		assert.strictEqual(store.state.memoryConfig.eta_utility, 0.5);
		assert.strictEqual(store.state.memoryConfig.ebbinghaus_lambda, 0.9, 'leftover ebbinghaus is not an expert default reset');
		assert.strictEqual(store.state.memoryConfig.retrieval_top_k, 50, 'product inject cap is not an expert default reset');

		store.patch({
			memorySessions: [{ id: 's1', title: 'Ship', messageCount: 2 }],
			memorySelectedSessionId: 's1',
			sessionId: 'other',
		});
		await controller.useMemorySessionAsContext('s1');
		assert.ok(posted.some(message => message.messageType === 'brain/useSessionAsContext' && (message.data as { sessionId?: string }).sessionId === 's1'));
		await controller.deleteMemorySession('s1');
		assert.ok(posted.some(message => message.messageType === 'history/delete' && (message.data as { id?: string }).id === 's1'));
		assert.deepStrictEqual(store.state.memorySessions, []);
		assert.strictEqual(store.state.memorySelectedSessionId, undefined);
	});

	test('KN-377 find, session tabs, fatal config, and accept-all exits edit mode', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'history/load': { sessionId: 'prev', title: 'Prev', history: [] },
			},
		});
		await timeout(0);

		store.patch({
			history: [
				{ id: 'u1', role: 'user', content: 'ship auth' },
				{ id: 'a1', role: 'assistant', content: 'ok', contextItems: [{ name: 'auth.ts', content: 'httpOnly cookie' }] },
			],
		});
		controller.openFind();
		assert.strictEqual(store.state.find.open, true);
		controller.updateFind({ query: 'httpOnly' });
		assert.deepStrictEqual(store.state.find.matchIndexes, [1]);
		assert.strictEqual(store.state.find.total, 1);
		controller.stepFind(1);
		assert.strictEqual(store.state.find.current, 0);
		controller.closeFind();
		assert.strictEqual(store.state.find.open, false);

		store.patch({
			showSessionTabs: true,
			tabs: [{ id: 'tab-a', title: 'Chat 1', sessionId: 's1' }, { id: 'tab-b', title: 'Chat 2', sessionId: 's2' }],
			activeTabId: 'tab-a',
			sessionId: 's1',
		});
		await controller.activateTab('tab-b');
		assert.ok(posted.some(message => message.messageType === 'history/load'));

		controller.applyConfig({
			config: {},
			configError: [{ fatal: true, message: 'bad yaml' }],
		});
		assert.strictEqual(store.state.fatalConfig, true);

		store.patch({
			mode: 'edit',
			sessionId: 'edit-sess',
			historySessions: [{ id: 'prev', title: 'Prev', date: '2026-09-27' }],
			codeToEdit: [{ filepath: 'src/a.ts', range: { start: { line: 0 }, end: { line: 1 } } }],
			applyStates: [{ streamId: 'diff-1', filepath: 'src/a.ts', status: 'done' }, { streamId: 'diff-2', filepath: 'src/b.ts', status: 'streaming' }],
		});
		controller.acceptAllApplies();
		assert.ok(posted.some(message => message.messageType === 'acceptDiff' && (message.data as { streamId?: string }).streamId === 'diff-1'));
		assert.ok(!posted.some(message => message.messageType === 'acceptDiff' && (message.data as { streamId?: string }).streamId === 'diff-2'));
		assert.strictEqual(store.state.mode, 'agent');
		assert.ok(posted.some(message => message.messageType === 'edit/exit'));
	});

	test('openHistorySession hydrates ChatHistoryItem.message and leftover empty sessionId', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'history/load': {
					session: {
						sessionId: '',
						title: 'leftover',
						history: [
							{ message: { role: 'user', content: [{ type: 'text', text: 'leftover transcript' }] } },
							{ message: { role: 'assistant', content: 'Reply' } },
						],
					},
				},
			},
		});
		await timeout(0);
		store.patch({ sessionId: '', history: [], overlay: 'history' });
		posted.length = 0;
		await controller.openHistorySession('');
		assert.strictEqual(store.state.overlay, null);
		assert.strictEqual(store.state.route, KnoxGuiRoute.Chat);
		assert.strictEqual(store.state.history[0]?.content, 'leftover transcript');
		assert.strictEqual(store.state.history[1]?.content, 'Reply');
		assert.ok(posted.some(message => message.messageType === 'history/load' && (message.data as { id: string }).id === ''));

		store.patch({ sessionId: 's1', history: [{ id: 'u', role: 'user', content: 'already' }], overlay: 'history' });
		posted.length = 0;
		await controller.openHistorySession('s1');
		assert.strictEqual(store.state.overlay, null);
		assert.strictEqual(store.state.history[0]?.content, 'already');
		assert.ok(!posted.some(message => message.messageType === 'history/load'));
	});

	test('KP leftover: historical resubmit cancels a pending generated tool', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);
		store.patch({
			mode: 'agent',
			modelTitle: 'GPT-4o',
			isStreaming: false,
			history: [
				{ id: 'u0', role: 'user', content: 'old' },
				{ id: 'a0', role: 'assistant', content: 'working', toolCalls: [{ id: 't1', name: 'builtin_edit_file', arguments: '{}', status: 'generated' }] },
			],
		});
		await controller.submitEditedUser(0, inputDocFromPlainText('new'));
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'abort' || message.messageType === 'tools/cancel'));
		assert.strictEqual(store.state.history[0]?.content, 'new');
		assert.ok(!store.state.history.some(item => item.toolCalls?.some(call => call.status === 'generated')));
	});

	test('KP leftover: git-diff fallback, calling cancel, alias session allowlist', async () => {
		const { controller, store, posted } = createHarness();
		await timeout(0);

		posted.length = 0;
		controller.openGitFile({
			filename: 'a.ts',
			filepath: 'src/a.ts',
			displayPath: 'src/a.ts',
			uri: 'file:///ws/a.ts',
			additions: 1,
			deletions: 0,
			fileType: 'TS',
			isBinary: false,
			status: 'modified',
		});
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'showFile'));
		assert.ok(posted.some(message => message.messageType === 'openGitChange' && (message.data as { uri: string }).uri === 'file:///ws/a.ts'));

		posted.length = 0;
		controller.openGitFile({
			filename: 'gone.ts',
			filepath: 'src/gone.ts',
			displayPath: 'src/gone.ts',
			uri: 'file:///ws/gone.ts',
			additions: 0,
			deletions: 1,
			fileType: 'TS',
			isBinary: false,
			status: 'deleted',
		});
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'openGitChange'));
		assert.ok(!posted.some(message => message.messageType === 'showFile'));

		store.patch({
			tools: [{ name: 'builtin_edit_file', group: 'Built-In' }],
			toolSettings: { builtin_edit_file: 'allowedWithPermission' },
			sessionToolAllowlist: ['edit'],
		});
		controller.cycleToolPermission('builtin_edit_file');
		assert.deepStrictEqual(store.state.sessionToolAllowlist, []);

		posted.length = 0;
		store.patch({
			isStreaming: true,
			history: [{
				id: 'a1',
				role: 'assistant',
				content: 'working',
				toolCalls: [{ id: 't1', name: 'builtin_run_terminal_command', arguments: '{}', status: 'calling' }],
			}],
		});
		controller.cancel();
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'abort'));
		assert.ok(posted.some(message => message.messageType === 'tools/cancel'));
		assert.ok(posted.some(message => message.messageType === 'agent/jobs'));
		assert.strictEqual(store.state.isStreaming, false);
	});

	test('T5 finishTurn stores a recipe capture on Memory; Recipes tab Preview/Apply reuse host replay', async () => {
		const { controller, store, posted } = createHarness({
			replies: {
				'knox/finishTurn': { captured: true, created: true, recipeId: 'rec1', title: 'Add lint script', status: 'candidate', at: '2026-10-24T00:00:00.000Z' },
				'knox/recipePreview': { recipeId: 'rec1', allowed: true, drifted: false, conflicts: [], files: 1, added: 1, removed: 0, text: '1 file(s), +1 -0' },
				'knox/recipeReplay': { status: 'applied', recipeId: 'rec1', checkpointId: 'cp1', restored: false, appliedPaths: ['package.json'] },
				'knox/recipeList': { recipes: [{ id: 'rec1', title: 'Add lint script', status: 'verified', uses: 2, ok: 2, reverted: 0, failedVerify: 0, files: 1, sourceCheckpointIds: [] }] },
			},
		});
		store.patch({
			sessionId: 's1',
			history: [
				{ id: 'u', role: 'user', content: 'add a lint script' },
				{ id: 'a', role: 'assistant', content: 'done' },
			],
		});
		finishTurn(controller);
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'knox/finishTurn'));
		assert.strictEqual(store.state.memoryRecipeCapture?.captured, true);
		assert.strictEqual(store.state.memoryRecipeCapture?.title, 'Add lint script');
		assert.strictEqual(store.state.memoryRecipeCapture?.status, 'candidate');

		store.patch({
			memoryTab: 'recipes',
			memoryRecipes: [{ id: 'rec1', title: 'Add lint script', status: 'verified', scope: 'project', uses: 1, ok: 1, reverted: 0, failedVerify: 0, files: 1, sourceCheckpointIds: [] }],
		});
		controller.previewMemoryRecipe('rec1');
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'knox/recipePreview'));
		assert.strictEqual(store.state.recipeDecision?.source, 'tab');
		assert.strictEqual(store.state.recipeDecision?.awaitingChoice, true);
		assert.ok(store.state.recipeDecision?.preview?.includes('1 file'));

		controller.answerRecipeChoice('apply');
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'knox/recipeReplay'));
		assert.strictEqual(store.state.recipeDecision?.replay?.status, 'applied');
		assert.strictEqual(store.state.recipeDecision?.undoCheckpointId, 'cp1');
		assert.strictEqual(store.state.recipeDecision?.awaitingChoice, false);
	});

	test('T13 Recipes tab can verify, restore, promote a skill, and open a source checkpoint', async () => {
		const recipes = [
			{ id: 'rec1', title: 'Add lint script', status: 'verified' as const, scope: 'project' as const, uses: 5, ok: 5, reverted: 0, failedVerify: 0, files: 1, sourceCheckpointIds: ['cp-lint'], skillEligible: true },
			{ id: 'rec2', title: 'Quarantined lint', status: 'quarantined' as const, scope: 'project' as const, uses: 1, ok: 0, reverted: 1, failedVerify: 0, files: 1, sourceCheckpointIds: [] as string[] },
			{ id: 'rec3', title: 'Lint candidate', status: 'candidate' as const, scope: 'project' as const, uses: 0, ok: 0, reverted: 0, failedVerify: 0, files: 1, oracleKind: 'build', sourceCheckpointIds: [] as string[] },
		];
		const { controller, store, posted } = createHarness({
			replies: {
				'knox/recipePromoteSkill': { ok: true, path: '/tmp/skills/lint/SKILL.md' },
			},
			respond: message => {
				if (message.messageType === 'knox/recipeSetStatus') {
					const data = message.data as { recipeId?: string; status?: typeof recipes[number]['status'] };
					const row = recipes.find(recipe => recipe.id === data.recipeId);
					if (row && data.status) {
						row.status = data.status;
					}
					return { content: { ok: true } };
				}
				if (message.messageType === 'knox/recipeList') {
					return { content: { recipes } };
				}
				return undefined;
			},
		});
		store.patch({
			memoryTab: 'recipes',
			memoryRecipes: recipes.map(recipe => ({ ...recipe })),
		});
		await controller.setMemoryRecipeStatus('rec3', 'verified');
		assert.ok(posted.some(message => message.messageType === 'knox/recipeSetStatus' && (message.data as { status?: string }).status === 'verified'));
		assert.strictEqual(store.state.memoryRecipes.find(recipe => recipe.id === 'rec3')?.status, 'verified');
		await controller.setMemoryRecipeStatus('rec2', 'candidate');
		assert.ok(posted.some(message => message.messageType === 'knox/recipeSetStatus' && (message.data as { status?: string }).status === 'candidate'));
		assert.strictEqual(store.state.memoryRecipes.find(recipe => recipe.id === 'rec2')?.status, 'candidate');
		posted.length = 0;
		controller.promoteRecipeSkill('project', 'rec1');
		await timeout(0);
		assert.ok(posted.some(message => message.messageType === 'knox/recipePromoteSkill'));
		assert.ok(store.state.recipeDecision?.skillResult?.includes('/tmp/skills/lint/SKILL.md'));
		controller.openRecipeCheckpoint('cp-lint');
		assert.strictEqual(store.state.selectedCheckpointId, 'cp-lint');
		assert.strictEqual(store.state.route, KnoxGuiRoute.CheckpointGraph);
	});
});
