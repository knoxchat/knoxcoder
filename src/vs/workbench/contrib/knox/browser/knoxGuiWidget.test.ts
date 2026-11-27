/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { IModelService } from '../../../../editor/common/services/model.js';
import assert from 'assert';
import { timeout } from '../../../../base/common/async.js';
import { isMacintosh } from '../../../../base/common/platform.js';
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
import { KNOX_GUI_LUMP_TOOLBAR, KNOX_GUI_MAIN_TEXT_ENTRY_KEY, KNOX_GUI_MAIN_TEXT_ENTRY_SHOWN_KEY, KNOX_OPEN_SETTINGS_COMMAND_ID } from '../common/knoxGuiChrome.js';
import { IKnoxGuiMessage, KnoxGuiRoute } from '../common/knoxGuiProtocol.js';
import { IKnoxGuiCheckpointDiffFile, IKnoxGuiCheckpointNode, IKnoxGuiGitDiffFile, IKnoxGuiHistoryItem, IKnoxGuiToolCall } from '../common/knoxGuiState.js';
import { CHAT_DISPLAY_WINDOW, CHAT_LOAD_MORE_COUNT } from '../common/knoxGuiChat.js';
import { TERMINAL_BODY_MAX_PX } from '../common/knoxGuiTools.js';
import { composerInputHistoryAdd, createComposerInputHistory, DEFAULT_MENTION_PROVIDER_TITLES, inputDocFromPlainText, SLASH_BUILTINS } from '../common/knoxGuiInput.js';
import { formatPlanText } from '../common/knoxGuiPanels.js';
import { knoxGuiT } from './gui/knoxGuiI18n.js';
import { MEMORY_TAB_IDS } from '../common/knoxGuiMemory.js';
import { IKnoxService } from '../common/knoxService.js';
import { KnoxGuiController } from './knoxGuiController.js';
import { KnoxGuiMessenger } from './knoxGuiMessenger.js';
import { KnoxGuiStore } from './knoxGuiStore.js';
import { KnoxGuiWidget } from './gui/knoxGuiWidget.js';
import { DEFAULT_CHECKPOINT_CONFIG } from '../common/knoxGuiCheckpoints.js';
import { checkpointTimelineEscape } from './gui/widget/checkpoints.js';
import { copyKnoxDocumentSelection, runKnoxEditCommand } from './gui/widget/editCommands.js';
import { SelectAllCommand } from '../../../../editor/browser/editorExtensions.js';
import { ServicesAccessor } from '../../../../platform/instantiation/common/instantiation.js';
import './knoxGuiEditCommands.js';
import { onCheckpointGraphKeyDown } from './gui/widget/checkpointGraph.js';
import { updatePinnedUserMessage } from './gui/widget/chrome.js';

suite('Knox native GUI widget chrome (GP-083)', () => {
	const disposables = ensureNoDisposablesAreLeakedInTestSuite();

	function withStickyScrollTop(run: () => void): void {
		const tops = new WeakMap<HTMLElement, number>();
		const desc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollTop')
			?? Object.getOwnPropertyDescriptor(Element.prototype, 'scrollTop');
		Object.defineProperty(HTMLElement.prototype, 'scrollTop', {
			configurable: true,
			get() { return tops.has(this) ? tops.get(this)! : (desc?.get?.call(this) ?? 0); },
			set(value: number) {
				tops.set(this, value);
				desc?.set?.call(this, value);
			},
		});
		try {
			run();
		} finally {
			if (desc) {
				Object.defineProperty(HTMLElement.prototype, 'scrollTop', desc);
			}
		}
	}

	async function mount(respond?: (message: IKnoxGuiMessage) => unknown): Promise<{ widget: KnoxGuiWidget; store: KnoxGuiStore; commands: string[] }> {
		const incoming = disposables.add(new Emitter<IKnoxGuiMessage>());
		const knoxService = new class extends mock<IKnoxService>() {
			override onDidReceiveGuiMessage = incoming.event;
			override async openChat(): Promise<void> { }
			override notifyGuiMessage(): void { }
			override async guiPost(message: IKnoxGuiMessage): Promise<void> {
				const content = respond?.(message);
				incoming.fire({
					messageType: message.messageType,
					messageId: message.messageId,
					data: content === undefined ? { done: true, status: 'error', error: 'unhandled' } : { done: true, status: 'success', content },
				});
			}
		};
		const store = disposables.add(new KnoxGuiStore());
		const messenger = disposables.add(new KnoxGuiMessenger(knoxService));
		const storage = disposables.add(new InMemoryStorageService());
		const commands: string[] = [];
		const commandService = new class extends mock<ICommandService>() {
			override executeCommand(commandId: string): Promise<undefined> {
				commands.push(commandId);
				return Promise.resolve(undefined);
			}
		};
		const controller = disposables.add(new KnoxGuiController(store, messenger, storage, commandService));
		await timeout(0);
		const parent = document.createElement('div');
		document.body.appendChild(parent);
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
		disposables.add({ dispose: () => parent.remove() });
		return { widget, store, commands };
	}

	function catalogConnect(root: HTMLElement, modelId: string, testId = 'knox-gui-add-model-connect'): HTMLButtonElement {
		return root.querySelector(`[data-model="${modelId}"] [data-testid="${testId}"]`) as HTMLButtonElement;
	}

	test('lump icons follow BlockSettingsTopToolbar order and omit Context, History, Settings, Models, Tools, Prompts, and Rules', async () => {
		const { widget } = await mount();
		const lump = widget.root.querySelector('[data-testid="knox-gui-lump"]');
		assert.ok(lump);
		const ids = Array.from(lump.querySelectorAll('[data-testid^="knox-gui-lump-"]')).map(el => el.getAttribute('data-testid'));
		assert.deepStrictEqual(ids, KNOX_GUI_LUMP_TOOLBAR.map(entry => `knox-gui-lump-${entry.id}`));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-context"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-history"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-settings"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-models"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-tools"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-prompts"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump-rules"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-starters'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="sample-prompts"]'), null);
		const newChat = lump.querySelector('[data-testid="knox-gui-new-chat"]') as HTMLElement;
		const center = lump.querySelector('[data-testid="knox-gui-toolbar-center"]') as HTMLElement;
		const mode = lump.querySelector('[data-testid="knox-gui-mode"]') as HTMLElement;
		assert.ok(newChat);
		assert.ok(center);
		assert.ok(mode);
		assert.ok(newChat.compareDocumentPosition(center) & Node.DOCUMENT_POSITION_FOLLOWING);
		assert.ok(center.compareDocumentPosition(mode) & Node.DOCUMENT_POSITION_FOLLOWING);
		assert.ok(center.querySelector('[data-testid="knox-gui-composer-collapse"]'));
		assert.strictEqual(center.querySelector('[data-testid="knox-gui-scroll-top"]'), null);
	});

	test('Edits/Auto is the mode dropdown', async () => {
		const { widget, store } = await mount();
		const trigger = widget.root.querySelector('[data-testid="knox-gui-mode-select"]') as HTMLButtonElement | null;
		assert.ok(trigger);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-mode-chat"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-mode-agent"]'), null);
		assert.ok(trigger.classList.contains('selected'));
		assert.ok(trigger.classList.contains('knox-gui-mode-nomodel'));
		assert.ok(trigger.textContent?.includes('Auto')); // default is fullAuto (YOLO)
		assert.ok(trigger.querySelector('svg.knox-gui-svg'));
		assert.strictEqual(trigger.getAttribute('data-menu-trigger'), 'true');
		trigger.click();
		const menu = widget.root.querySelector('[data-testid="knox-gui-agent-menu"]') as HTMLElement;
		assert.ok(menu);
		assert.ok(menu.classList.contains('knox-gui-popover-anchored'));
		assert.strictEqual(menu.parentElement, widget.root);
		const items = Array.from(menu.querySelectorAll<HTMLButtonElement>('.knox-gui-popover-item'));
		assert.ok(items.length >= 5);
		items[1].click();
		assert.strictEqual(store.state.permissionMode, 'fullAuto');
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-agent-menu"]'), null);
		const reopen = widget.root.querySelector('[data-testid="knox-gui-mode-select"]') as HTMLButtonElement | null;
		assert.ok(reopen);
		reopen.click();
		const planToggle = widget.root.querySelector('[data-testid="knox-gui-plan-mode"]') as HTMLButtonElement | null;
		assert.ok(planToggle);
		assert.strictEqual(planToggle.getAttribute('aria-checked'), 'false');
		planToggle.click();
		assert.strictEqual(store.state.planMode, true);
		store.patch({ mode: 'edit' });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-mode-edit"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-mode-select"]'));
	});

	test('Plan mode shows Execute plan and leaving it submits the plan', async () => {
		const { widget, store } = await mount();
		const planText = formatPlanText({
			title: 'Fix add()',
			steps: [
				{ id: 's1', title: 'Read add.ts', status: 'done' },
				{ id: 's2', title: 'Edit add.ts', status: 'pending' },
			],
		});
		store.patch({
			planMode: true,
			history: [{ id: 'a', role: 'assistant', content: planText }],
		});
		const execute = widget.root.querySelector('[data-testid="knox-gui-execute-plan"]') as HTMLButtonElement | null;
		assert.ok(execute);
		execute.click();
		assert.strictEqual(store.state.planMode, false);
		assert.strictEqual(store.state.executePlanTurn, true);
	});

	test('Execute with remaining 0 toasts and does not submit (K-066)', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			return undefined;
		});
		const planText = formatPlanText({
			title: 'Already done',
			steps: [
				{ id: 's1', title: 'Read add.ts', status: 'done' },
				{ id: 's2', title: 'Edit add.ts', status: 'done' },
			],
		});
		store.patch({
			planMode: true,
			history: [{ id: 'a', role: 'assistant', content: planText }],
		});
		widget.controller.executePlan();
		assert.strictEqual(store.state.planMode, false);
		assert.strictEqual(store.state.executePlanTurn, false);
		assert.ok(posted.some(entry => entry.type === 'showToast' && JSON.stringify(entry.data).includes('remaining is 0')));
		assert.ok(!store.state.history.some(item => item.role === 'user' && item.content.includes('Execute the approved plan')));
	});

	test('files-changed row shows green +N and red -N', async () => {
		const { widget, store } = await mount();
		const file: IKnoxGuiGitDiffFile = {
			filename: 'a.ts',
			filepath: 'src/a.ts',
			displayPath: 'src/a.ts',
			uri: 'src/a.ts',
			additions: 4,
			deletions: 2,
			fileType: 'TS',
			isBinary: false,
			status: 'modified',
		};
		store.patch({ gitDiffFiles: [file] });
		const panel = widget.root.querySelector('[data-testid="git-diff-status-panel"]');
		assert.ok(panel);
		assert.ok(panel.textContent?.includes('4'));
		assert.strictEqual(panel.querySelector('.knox-gui-diff-add')?.textContent, '+4');
		assert.strictEqual(panel.querySelector('.knox-gui-diff-del')?.textContent, '-2');
	});

	test('streaming file edits show CheckPoint +N/-N on each code block', async () => {
		const { widget, store } = await mount();
		store.patch({
			isStreaming: true,
			history: historyWithTool({
				id: 'patch',
				name: 'builtin_apply_patch',
				arguments: '{"patch":"*** Begin Patch\\n*** Update File: i915.rs\\n@@\\n pub fn init() {\\n+    let _ = modeset_self_test();\\n*** Add File: vlan.rs\\n+pub const GATE_VLAN_MARKER: &str = \\"gate\\";\\n+fn vlan_self_test() -> bool {\\n*** End Patch"}',
				status: 'calling',
				parsedArgs: {
					patch: [
						'*** Begin Patch',
						'*** Update File: i915.rs',
						'@@',
						' pub fn init() {',
						'+    let _ = modeset_self_test();',
						'*** Add File: vlan.rs',
						'+pub const GATE_VLAN_MARKER: &str = "gate";',
						'+fn vlan_self_test() -> bool {',
						'*** End Patch',
					].join('\n'),
				},
			}),
		});
		const cards = widget.root.querySelectorAll('[data-testid="step-container-pre-toolbar"]');
		assert.ok(cards.length >= 2, 'one code card per patched file');
		const stats = Array.from(widget.root.querySelectorAll('[data-testid="checkpoint-diff-stats"]')).map(el => el.textContent);
		assert.ok(stats.some(text => text?.includes('+1')));
		assert.ok(stats.some(text => text?.includes('+2')));
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-diff-stats"]')?.getAttribute('data-diff-source') === 'checkpoint');
		assert.ok(widget.root.querySelector('[data-testid="clickable-file-path"]')?.textContent?.includes('i915.rs'));
		assert.ok(Array.from(widget.root.querySelectorAll('[data-testid="clickable-file-path"]')).some(el => el.textContent?.includes('vlan.rs')));

		store.patch({
			isStreaming: true,
			history: historyWithTool({
				id: 'edit',
				name: 'builtin_edit_file',
				arguments: '{"filepath":"main.rs","old_string":"old","new_string":"new"}',
				status: 'calling',
				parsedArgs: { filepath: 'main.rs', old_string: 'old', new_string: 'new' },
			}),
		});
		const editStats = widget.root.querySelector('[data-testid="checkpoint-diff-stats"]')?.textContent ?? '';
		assert.ok(editStats.includes('+1'), editStats);
		assert.ok(editStats.includes('-1'), editStats);
		assert.ok(widget.root.querySelector('[data-testid="clickable-file-path"]')?.textContent?.includes('main.rs'));

		store.patch({
			history: historyWithTool({
				id: 'create',
				name: 'builtin_create_new_file',
				arguments: '{"filepath":"src/new.ts","contents":"export const x = 1;\\nexport const y = 2;"}',
				status: 'done',
				parsedArgs: { filepath: 'src/new.ts', contents: 'export const x = 1;\nexport const y = 2;' },
			}),
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-diff-stats"] .odp-text-green')?.textContent, '+2');
	});

	test('composer always shows a model trigger and paper-plane Send', async () => {
		const { widget } = await mount();
		const model = widget.root.querySelector('[data-testid="knox-gui-model-select"]') as HTMLButtonElement | null;
		const send = widget.root.querySelector('[data-testid="knox-gui-send"]') as HTMLButtonElement | null;
		assert.ok(model);
		assert.ok(send);
		assert.ok(send.textContent?.includes('Send'));
		assert.ok(send.querySelector('svg.knox-gui-svg'));
		assert.ok(send.classList.contains('knox-gui-send'));
	});

	test('attach-image button appears only when imagesSupported', async () => {
		const { widget, store } = await mount();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-attach-image"]'), null);
		store.patch({ imagesSupported: true });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-attach-image"]'));
		store.patch({ imagesSupported: false });
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-attach-image"]'), null);
	});

	test('models overlay has no per-role pickers', async () => {
		const { widget, store } = await mount();
		store.patch({
			overlay: 'models',
			profileType: 'local',
			modelsByRole: {
				chat: [{ title: 'GPT-4o', provider: 'knoxchat', model: 'openai/gpt-4o' }],
				edit: [],
				apply: [],
				viewRead: [],
				realTimeSearch: [],
			},
			selectedModelByRole: { chat: 'GPT-4o' },
			modelTitle: 'GPT-4o',
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-role-chat"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-model-roles'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-role-gear'), null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-open-config"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-add-model-catalog"]'), null);
		assert.strictEqual(store.state.route, 'chat');
	});

	test('locked History editor renders conversation history, not the chat composer', async () => {
		const { widget, store } = await mount();
		store.lockView(KnoxGuiRoute.History);
		store.patch({
			historySessions: [{ id: 'sess-1', title: 'Ship API', date: String(Date.now()) }],
		});
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		assert.ok(widget.root.classList.contains('knox-gui-dedicated'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-history"]'));
		assert.ok(widget.root.querySelector('[data-testid="history-search"]'));
		assert.ok(widget.root.querySelector('[data-testid="history-select"]'));
		assert.ok(widget.root.querySelector('[data-session-id="sess-1"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-page-back'), null);
		store.patch({ route: KnoxGuiRoute.Chat, overlay: 'history' });
		assert.strictEqual(store.state.route, KnoxGuiRoute.History);
		assert.strictEqual(store.state.overlay, null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-history"]'));
	});

	test('locked History editor adds a saved session live and keeps search', async () => {
		const { widget, store } = await mount();
		store.lockView(KnoxGuiRoute.History);
		const yesterday = String(Date.now() - 86_400_000);
		store.patch({
			sessionId: '',
			historySessions: [{ id: 'old', title: 'Yesterday snake', date: yesterday }],
		});
		const search = widget.root.querySelector('[data-testid="history-search"]') as HTMLInputElement;
		assert.ok(search);
		search.value = 'how';
		search.dispatchEvent(new Event('input', { bubbles: true }));
		store.patch({
			sessionId: 'howdy',
			historySessions: [
				{ id: 'howdy', title: 'howdy', date: String(Date.now()) },
				{ id: 'old', title: 'Yesterday snake', date: yesterday },
			],
		});
		const howdy = widget.root.querySelector('[data-session-id="howdy"]');
		assert.ok(howdy);
		assert.ok(howdy.classList.contains('current'));
		assert.strictEqual(widget.root.querySelector('[data-session-id="old"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="history-count"]')?.textContent?.includes('1'));
		assert.strictEqual((widget.root.querySelector('[data-testid="history-search"]') as HTMLInputElement).value, 'how');
	});

	test('locked Settings editor renders settings, not the chat composer', async () => {
		const { widget, store } = await mount();
		store.lockView(KnoxGuiRoute.Config);
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		assert.ok(widget.root.classList.contains('knox-gui-dedicated'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings-nav"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-tab-general"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings-general"]'));
		assert.ok(widget.root.querySelector('.knox-gui-settings-card'));
		assert.ok(widget.root.textContent?.includes('Appearance') || widget.root.textContent?.includes('外观'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-tools'), null);
		store.patch({
			settingsTab: 'models',
			modelsByRole: {
				chat: [{ title: 'KnoxStudio · DeepSeek: V3.2', provider: 'knoxchat', model: 'deepseek/deepseek-chat' }],
				edit: [],
				apply: [],
				viewRead: [],
				realTimeSearch: [],
			},
			selectedModelByRole: { chat: 'KnoxStudio · DeepSeek: V3.2' },
			modelTitle: 'KnoxStudio · DeepSeek: V3.2',
			profileType: 'local',
			profileId: 'p1',
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-tab-models"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings-models"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-model-roles'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-role-chat"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-role-gear'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-open-config"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-add-model-subtext'), null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-model-catalog"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-add-model-form-title'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-models"] .knox-gui-settings-heading'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-models"] .knox-gui-add-model-label'), null);
		assert.ok(widget.root.querySelector('.knox-gui-add-model-toolbar'));
		assert.ok(widget.root.querySelector('.knox-gui-add-model-provider-logo'));
		assert.ok(!widget.root.textContent?.includes('Add models for this profile'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-general"]'), null);
		store.patch({ settingsTab: 'tools' });
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-tab-tools"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings-tools"]'));
		assert.ok(widget.root.querySelector('.knox-gui-tools'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-general"]'), null);
		store.patch({
			settingsTab: 'prompts',
			slashCommands: [{ name: 'commit', description: 'Commit changes', prompt: 'commit the work' }],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-tab-prompts"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings-prompts"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-prompt-name')?.textContent, 'commit');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-prompt"]'));
		(widget.root.querySelector('[data-testid="knox-gui-add-prompt"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-prompt-dialog"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-tools"]'), null);
		store.patch({
			settingsTab: 'rules',
			promptDraft: undefined,
			rules: [{ title: 'Always be concise', body: 'Be concise', source: 'local' }],
			profileType: 'local',
			profileId: 'p1',
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-tab-rules"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings-rules"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-rule-card-0"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-explore-blocks"]'));
		(widget.root.querySelector('[data-testid="knox-gui-rule-expand-0"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-rule-dialog"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-prompts"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-input'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-page-back'), null);
		store.patch({
			route: KnoxGuiRoute.Chat,
			overlay: 'settings',
			showSessionTabs: true,
			tabs: [{ id: 'a', title: 'Chat 1' }, { id: 'b', title: 'Chat 2' }, { id: 'c', title: 'Use rust' }],
			activeTabId: 'c',
		});
		assert.strictEqual(store.state.route, KnoxGuiRoute.Config);
		assert.strictEqual(store.state.overlay, null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-settings"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-tabs"]'), null);
	});

	test('locked Memory editor renders the panel, not the chat composer', async () => {
		const { widget, store } = await mount();
		store.lockView(KnoxGuiRoute.Memory);
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		assert.ok(widget.root.classList.contains('knox-gui-dedicated'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-lump"]'), null);
		store.patch({ route: KnoxGuiRoute.Chat, showSessionTabs: true, tabs: [{ id: 'a', title: '1' }, { id: 'b', title: '2' }] });
		assert.strictEqual(store.state.route, KnoxGuiRoute.Memory);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input'), null);
	});

	test('add-model provider cards show KnoxStudio, OpenRouter, OpenAI, and Anthropic logos', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			return {};
		});
		store.navigate('/addModel');
		assert.ok(widget.root.textContent?.includes('KnoxStudio'));
		const logos = widget.root.querySelectorAll('img.knox-gui-provider-icon');
		assert.strictEqual(logos.length, 4);
		const srcs = Array.from(logos).map(img => (img as HTMLImageElement).src);
		assert.ok(srcs.some(src => src.includes('knoxchat.png')));
		assert.ok(srcs.some(src => src.includes('openrouter.svg')));
		assert.ok(srcs.some(src => src.includes('openai.svg')));
		assert.ok(srcs.some(src => src.includes('anthropic.svg')));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-provider-openrouter"]'));
		assert.strictEqual(widget.root.querySelectorAll('.knox-gui-add-model-options li').length, 2);
		(widget.root.querySelector('[data-testid="knox-gui-add-model-by-model"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-model-pack-openai-gpt-6.1-sol"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-model-pack-openai-gpt-6-luna"]'));
		assert.ok(!widget.root.querySelector('[data-testid="knox-gui-model-pack-openai-AUTODETECT"]'));
		assert.ok(widget.root.querySelector('.knox-gui-page-intro h2')?.textContent);
		assert.ok(widget.root.querySelector('.knox-gui-rule'));
		(widget.root.querySelector('[data-testid="knox-gui-model-pack-openai-gpt-6-luna"]') as HTMLButtonElement).click();
		assert.ok(posted.some(item => item.type === 'config/addModel'));
	});

	test('checkpoint graph SVG stays mounted across tab switches', async () => {
		const { widget, store } = await mount();
		const node: IKnoxGuiCheckpointNode = {
			id: 'cp1',
			description: 'head',
			created: new Date().toISOString(),
			kind: 'manual',
			tags: [],
			shortId: 'cp1',
			pinned: false,
			changedPaths: [],
			parents: [],
			fileChanges: { added: 0, modified: 0, deleted: 0 },
		};
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 1 },
			checkpoints: [node],
			checkpointView: 'graph',
		});
		assert.strictEqual(store.state.route, KnoxGuiRoute.CheckpointGraph);
		const svg = widget.root.querySelector('[data-testid="checkpoint-graph-svg"]');
		assert.ok(svg);
		store.patch({ checkpointView: 'analysis' });
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-graph-svg"]'), svg);
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-mount"]')?.classList.contains('hidden'));
		store.patch({ checkpointView: 'graph' });
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-graph-svg"]'), svg);
		assert.ok(!widget.root.querySelector('[data-testid="checkpoint-graph-mount"]')?.classList.contains('hidden'));
	});

	test('KN-370 setTheme applies theme kind and CSS vars on the widget root', async () => {
		const { widget, store } = await mount();
		store.patch({
			vscTheme: { base: 'vs-dark', colors: { 'editor.background': '#1e1e1e' } },
			vscColors: { '--vscode-editor-background': '#1e1e1e' },
			vscTokenColors: { '.hljs-comment': '#6A9955' },
		});
		assert.strictEqual(widget.root.getAttribute('data-knox-theme-base'), 'vs-dark');
		assert.strictEqual(widget.root.getAttribute('data-knox-theme-kind'), 'dark');
		assert.strictEqual(widget.root.style.getPropertyValue('--vscode-editor-background'), '#1e1e1e');
		assert.ok(widget.themeStyleEl.textContent?.includes('.hljs-comment'));
		assert.strictEqual(widget.isLightTheme(), false);
		store.patch({
			vscTheme: { base: 'vs', colors: { 'editor.background': '#ffffff' } },
			vscColors: { '--vscode-editor-background': '#ffffff' },
			vscTokenColors: { '.hljs-keyword': '#0000ff' },
		});
		assert.strictEqual(widget.root.getAttribute('data-knox-theme-kind'), 'light');
		assert.strictEqual(widget.isLightTheme(), true);
	});

	test('KP-001 history load shows the 3x3 drive loader and keeps the elapsed origin', async () => {
		const { widget, store } = await mount();
		store.patch({ isLoadingHistory: true });
		const wrap = widget.root.querySelector('[data-testid="chat-history-loading"]');
		const state = wrap?.querySelector('[data-testid="sent-message-loading-state"]');
		assert.ok(wrap);
		assert.ok(state);
		assert.strictEqual(wrap.querySelectorAll('.knox-gui-loading-pixel').length, 9);
		assert.ok(!wrap.querySelector('.knox-gui-loading-pixel.round'));
		assert.ok(state.querySelector('.knox-gui-loading-label')?.textContent?.includes('Loading'));
		assert.ok(/\d+\.\d+s$/.test(state.querySelector('.knox-gui-loading-elapsed')?.textContent ?? ''));
		assert.ok(state.getAttribute('aria-label')?.includes('Loading'));
		const origin = widget.historyLoadingStartedAt;
		assert.ok(typeof origin === 'number');
		store.patch({ sessionTitle: 'still loading' });
		assert.strictEqual(widget.historyLoadingStartedAt, origin);
		const elapsed = widget.root.querySelector('.knox-gui-loading-elapsed');
		assert.ok(elapsed);
		const first = elapsed.textContent;
		await timeout(150);
		assert.notStrictEqual(widget.root.querySelector('.knox-gui-loading-elapsed')?.textContent, first);
		store.patch({ isLoadingHistory: false });
		assert.strictEqual(widget.root.querySelector('[data-testid="chat-history-loading"]'), null);
		assert.strictEqual(widget.historyLoadingStartedAt, undefined);
	});

	test('S-14 stats page shows only the KnoxChat billing note', async () => {
		const { widget, store } = await mount();
		store.patch({ route: KnoxGuiRoute.Stats });
		const page = widget.root.querySelector('[data-testid="knox-gui-stats"]');
		assert.ok(page?.querySelector('.knox-gui-stats-billing'));
		assert.ok(!page?.querySelector('table'));
	});

	test('composer IME composition is not rewritten into Latin pinyin', async () => {
		const { widget, store } = await mount();
		store.setInputDoc(inputDocFromPlainText('文化'));
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		const paragraph = editor.querySelector('p') ?? editor;
		const composing = document.createTextNode('wenhua');
		paragraph.append(composing);
		editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: 'wenhua' }));
		editor.dispatchEvent(new InputEvent('input', { bubbles: true, isComposing: true, data: 'wenhua', inputType: 'insertCompositionText' }));
		assert.strictEqual(widget.composerImeDepth > 0, true);
		assert.strictEqual(composing.parentNode, paragraph);
		assert.ok(!store.state.input.includes('wenhua'), 'store must not snapshot pinyin while composing');
		store.setInputDoc(inputDocFromPlainText('stale'));
		assert.strictEqual(composing.parentNode, paragraph, 'paintInputDoc must not replaceChildren during composition');
		assert.strictEqual(widget.editorEl, editor);
		store.patch({ sessionTitle: 'during-ime' });
		assert.strictEqual(widget.editorEl, editor, 'full render must wait until compositionend');
		widget.render();
		assert.strictEqual(widget.editorEl, editor, 'direct render() must wait until compositionend');
		composing.textContent = '文化';
		editor.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '文化' }));
		assert.strictEqual(widget.composerImeDepth, 0);
		assert.ok(store.state.input.includes('文化'));
		assert.ok(!store.state.input.includes('wenhua'));
	});

	test('empty composer hides the placeholder for the whole IME composition', async () => {
		const { widget } = await mount();
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		assert.strictEqual(editor.dataset.empty, 'true');
		editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
		assert.strictEqual(editor.dataset.composing, 'true');
		assert.strictEqual(editor.dataset.empty, 'false');
		editor.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '' }));
		assert.ok(!editor.dataset.composing);
	});

	test('IME candidate Enter does not submit while composing or right after compositionend', async () => {
		const { widget, store } = await mount();
		store.setInputDoc(inputDocFromPlainText('文化'));
		let submitted = 0;
		widget.controller.submit = (async () => { submitted++; }) as typeof widget.controller.submit;
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		const enter = () => new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
		editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: 'wenhua' }));
		widget.onEditorKeyDown(enter());
		assert.strictEqual(submitted, 0);
		assert.ok(widget.composerImeDepth > 0);
		editor.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '文化' }));
		const leftover = enter();
		widget.onEditorKeyDown(leftover);
		assert.strictEqual(submitted, 0, 'confirm Enter after compositionend must not submit');
		assert.strictEqual(leftover.defaultPrevented, true);
		widget.composerImeIgnoreSubmitUntil = 0;
		widget.onEditorKeyDown(enter());
		assert.strictEqual(submitted, 1);
	});

	test('stray compositionend does not rebuild the composer', async () => {
		const { widget, store } = await mount();
		store.setInputDoc(inputDocFromPlainText('文化'));
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		assert.strictEqual(widget.composerImeDepth, 0);
		editor.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '' }));
		assert.strictEqual(widget.editorEl, editor);
		assert.strictEqual(widget.composerImeDepth, 0);
		assert.ok(store.state.input.includes('文化'));
	});

	test('root shortcuts stay idle while the composer IME is composing', async () => {
		const { widget, store } = await mount();
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		editor.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: 'ni' }));
		widget.onRootKeyDown(new KeyboardEvent('keydown', { key: 'f', metaKey: true, ctrlKey: true, bubbles: true, cancelable: true }));
		assert.strictEqual(store.state.find.open, false);
		editor.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '你' }));
	});

	test('I-05 composer code block: newest expanded, header toggles, name opens lines, X deletes', async () => {
		const posted: string[] = [];
		const { widget, store } = await mount(message => { posted.push(message.messageType); return undefined; });
		store.setInputDoc([
			{ type: 'codeBlock', code: 'const a = 1;', language: 'typescript', filepath: '/w/a.ts', range: { start: 0, end: 1 } },
			{ type: 'codeBlock', code: 'const b = 2;', language: 'typescript', filepath: '/w/b.ts' },
			{ type: 'paragraph', content: [] },
		]);
		const chips = () => Array.from(widget.root.querySelectorAll<HTMLElement>('[data-testid="knox-gui-input-code-block"]'));
		const bodyOf = (chip: HTMLElement) => chip.querySelector<HTMLElement>('.knox-gui-input-code-body')!;
		assert.strictEqual(chips().length, 2);
		assert.strictEqual(bodyOf(chips()[0]).hidden, true);
		assert.strictEqual(bodyOf(chips()[1]).hidden, false);
		assert.ok(chips()[0].textContent?.includes('a.ts (1-2)'));
		chips()[0].querySelector<HTMLElement>('.knox-gui-input-code-head')!.click();
		assert.strictEqual(bodyOf(chips()[0]).hidden, false);
		const editor = widget.root.querySelector<HTMLElement>('.knox-gui-input')!;
		const read = widget.readInputDoc(editor);
		assert.deepStrictEqual(read[0], { type: 'codeBlock', code: 'const a = 1;', language: 'typescript', filepath: '/w/a.ts', range: { start: 0, end: 1 } });
		chips()[0].querySelector<HTMLElement>('[data-testid="knox-gui-input-code-open"]')!.click();
		await timeout(0);
		assert.ok(posted.includes('showLines'));
		assert.strictEqual(bodyOf(chips()[0]).hidden, false);
		chips()[0].querySelector<HTMLElement>('.knox-gui-input-code-remove')!.click();
		assert.deepStrictEqual(store.state.inputDoc.filter(block => block.type === 'codeBlock').map(block => block.type === 'codeBlock' && block.filepath), ['/w/b.ts']);
	});

	test('I-22 pending tool row: session badge disabled, actions hidden when auto-approved', async () => {
		const { widget, store } = await mount();
		const pending: IKnoxGuiToolCall = { id: 'p', name: 'builtin_read_file', arguments: '{}', status: 'generated' };
		store.patch({
			tools: [{ name: 'builtin_read_file', group: 'Built-In' }],
			toolSettings: { builtin_read_file: 'allowedWithPermission' },
			sessionToolAllowlist: ['builtin_read_file'],
			history: historyWithTool(pending),
			overlay: 'tools',
		});
		const row = () => widget.root.querySelector<HTMLElement>('[data-testid="tool-permission-row-builtin_read_file"]')!;
		assert.strictEqual(row().getAttribute('data-pending'), 'true');
		assert.strictEqual((row().querySelector('[data-testid="tool-permission-badge"]') as HTMLButtonElement).disabled, true);
		assert.ok(!row().querySelector('[data-testid="permission-action-buttons"]'));
		store.patch({ sessionToolAllowlist: [], permissionMode: 'fullAuto' });
		assert.ok(!row().querySelector('[data-testid="permission-action-buttons"]'));
		store.patch({ permissionMode: 'acceptEdits' });
		const actions = row().querySelector('[data-testid="permission-action-buttons"]');
		assert.ok(actions);
		assert.strictEqual(actions.getAttribute('role'), 'group');
		assert.ok(actions.getAttribute('aria-label'));

		store.patch({
			tools: [{ name: 'builtin_edit_file', group: 'Built-In' }],
			toolSettings: { builtin_edit_file: 'allowedWithPermission' },
			sessionToolAllowlist: [],
			history: historyWithTool({ id: 'p2', name: 'edit', arguments: '{}', status: 'generated' }),
			overlay: 'tools',
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="tool-permission-row-builtin_edit_file"]')?.getAttribute('data-pending'), 'true');
	});

	test('host tool_ask paints Approve/Deny for a shell command even in Auto', async () => {
		const { widget, store } = await mount();
		widget.setComposerCollapsed(true);
		const pending: IKnoxGuiToolCall = {
			id: 'sh',
			name: 'builtin_run_terminal_command',
			arguments: '{"command":"node --check script.js"}',
			status: 'generated',
			parsedArgs: { command: 'node --check script.js' },
		};
		store.patch({
			isStreaming: true,
			permissionMode: 'fullAuto',
			toolSettings: {},
			tools: [{ name: 'builtin_run_terminal_command', group: 'Built-In', wouldLikeTo: 'run the following terminal command:' }],
			history: historyWithTool(pending),
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-chat-tool-buttons"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="permission-action-buttons"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-thinking-indicator"]'), null);
		store.patch({
			history: historyWithTool({ ...pending, awaitingApproval: true }),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-chat-tool-buttons"]'));
		assert.ok(widget.root.querySelector('[data-testid="accept-tool-call-button"]'));
		assert.ok(widget.root.querySelector('[data-testid="deny-tool-call-button"]'));
		const copy = widget.root.querySelector('.knox-gui-tool-status-copy')?.textContent ?? '';
		assert.ok(copy.includes('Would like to'));
		assert.ok(!/Would like to would like to/i.test(copy));
	});

	test('I-23 lump section fades out for 300ms after it closes', async () => {
		const { widget, store } = await mount();
		store.patch({ overlay: 'rules' });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-overlay-rules"].knox-gui-overlay-enter'));
		store.patch({ overlay: 'prompts' });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-overlay-prompts"]'));
		store.patch({ overlay: null });
		assert.ok(!widget.root.querySelector('[data-testid="knox-gui-overlay-prompts"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-overlay-leaving"].knox-gui-overlay-leave'));
		await timeout(350);
		assert.ok(!widget.root.querySelector('[data-testid="knox-gui-overlay-leaving"]'));
	});

	test('settings overlay keeps scroll position when the widget rebuilds', async () => {
		const { widget, store } = await mount();
		store.patch({ overlay: 'settings' });
		const overlay = () => widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-overlay-settings"]');
		const first = overlay();
		assert.ok(first);
		withStickyScrollTop(() => {
			first.scrollTop = 220;
			store.patch({ sessionTitle: 'git-poll' });
			const next = overlay();
			assert.ok(next);
			assert.notStrictEqual(next, first);
			assert.strictEqual(next.scrollTop, 220);
		});
	});

	test('history overlay keeps scroll position when the widget rebuilds', async () => {
		const { widget, store } = await mount();
		store.patch({ overlay: 'history' });
		const overlay = () => widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-overlay-history"]');
		const first = overlay();
		assert.ok(first);
		withStickyScrollTop(() => {
			first.scrollTop = 160;
			store.patch({ gitDiffFiles: [] });
			const next = overlay();
			assert.ok(next);
			assert.notStrictEqual(next, first);
			assert.strictEqual(next.scrollTop, 160);
		});
	});

	test('config page keeps body scroll position when the widget rebuilds', async () => {
		const { widget, store } = await mount();
		store.patch({ route: KnoxGuiRoute.Config });
		assert.ok(widget.root.querySelector('.knox-gui-settings-card'));
		const first = widget.bodyEl;
		assert.ok(first);
		assert.strictEqual(first.getAttribute('data-testid'), 'knox-gui-body');
		withStickyScrollTop(() => {
			first.scrollTop = 240;
			store.patch({ sessionTitle: 'git-poll' });
			const next = widget.bodyEl;
			assert.ok(next);
			assert.notStrictEqual(next, first);
			assert.strictEqual(next.scrollTop, 240);
		});
	});

	test('streaming patches keep a transcript selection so it can be copied', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'hi' };
		store.patch({ isStreaming: true, history: [user, { id: 'a', role: 'assistant', content: 'hello world' }] });
		const paragraph = widget.root.querySelector('.knox-gui-stream-body p') ?? widget.root.querySelector('.knox-gui-stream-body');
		assert.ok(paragraph);
		let text = paragraph.firstChild;
		while (text && text.nodeType !== Node.TEXT_NODE) {
			text = text.firstChild;
		}
		assert.ok(text);
		const selection = document.getSelection()!;
		const range = document.createRange();
		range.setStart(text, 0);
		range.setEnd(text, 5);
		selection.removeAllRanges();
		selection.addRange(range);
		assert.strictEqual(selection.toString(), 'hello');
		store.patch({ history: [user, { id: 'a', role: 'assistant', content: 'hello world and more' }] });
		assert.strictEqual(document.getSelection()?.toString(), 'hello');
		assert.strictEqual(copyKnoxDocumentSelection(), true);
		assert.ok(widget.root.querySelector('.knox-gui-body-chat'));

		const live = widget.root.querySelector('.knox-gui-stream-body') as HTMLElement;
		live.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 24, clientY: 24 }));
		const menu = widget.root.querySelector('[data-testid="knox-gui-osr-menu"]');
		assert.ok(menu?.textContent?.toLowerCase().includes('copy'));
	});

	test('clicking the floating sent prompt shows the history input bar', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'Use rust to create a snake game' };
		store.patch({ isStreaming: true, history: [user, { id: 'a', role: 'assistant', content: '', thinking: 'planning' }] });
		const host = widget.root.querySelector('[data-testid="floating-sent-host"]') as HTMLElement;
		assert.ok(host.querySelector('[data-testid="last-user-composer"]'));
		const input = host.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
		const bar = host.querySelector('.knox-gui-history-editor .knox-gui-input-bar') as HTMLElement;
		assert.ok(input);
		assert.strictEqual(input.contentEditable, 'false');
		assert.ok(bar.classList.contains('knox-gui-input-bar--hidden'));
		input.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
		assert.strictEqual(bar.classList.contains('knox-gui-input-bar--hidden'), false);
		assert.strictEqual(widget.focusedHistoryId, 'u');
		assert.strictEqual(input.contentEditable, 'true');
		await timeout(0);
		assert.strictEqual(document.activeElement, input);
		store.patch({ history: [user, { id: 'a', role: 'assistant', content: 'working on it' }] });
		const nextBar = widget.root.querySelector('[data-testid="floating-sent-host"] .knox-gui-history-editor .knox-gui-input-bar') as HTMLElement;
		assert.ok(nextBar);
		assert.strictEqual(nextBar.classList.contains('knox-gui-input-bar--hidden'), false);
		await timeout(0);
		assert.strictEqual(document.activeElement, widget.root.querySelector('[data-testid="floating-sent-host"] [data-testid="knox-gui-history-input"]'));
	});

	test('clicking the pinned user preview shows the history input immediately', async () => {
		const { widget, store } = await mount();
		store.patch({
			history: [
				{ id: 'u1', role: 'user', content: 'first prompt to edit' },
				{ id: 'a1', role: 'assistant', content: 'reply one' },
				{ id: 'u2', role: 'user', content: 'second' },
				{ id: 'a2', role: 'assistant', content: 'reply two' },
			],
		});
		const body = widget.bodyEl!;
		const firstComposer = widget.root.querySelector('.knox-gui-history-composer[data-index="0"]') as HTMLElement;
		assert.ok(firstComposer);
		const original = HTMLElement.prototype.getBoundingClientRect;
		HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
			const box = { left: 0, right: 400, width: 400, x: 0, toJSON() { return {}; } };
			if (this === body) {
				return { ...box, top: 80, bottom: 480, height: 400, y: 80 };
			}
			if (this === firstComposer || this.getAttribute?.('data-index') === '0') {
				return { ...box, top: 10, bottom: 50, height: 40, y: 10 };
			}
			return { ...box, top: 200, bottom: 280, height: 80, y: 200 };
		};
		try {
			updatePinnedUserMessage(widget);
			const pin = widget.root.querySelector('[data-testid="pinned-user-message"]') as HTMLElement;
			assert.ok(pin);
			assert.strictEqual(pin.querySelector('[data-testid="knox-gui-history-input"]'), null);
			pin.click();
			const input = pin.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
			assert.ok(input);
			assert.ok(pin.classList.contains('knox-gui-pinned-user--editing'));
			assert.strictEqual(widget.focusedHistoryId, 'u1');
			const bar = pin.querySelector('.knox-gui-input-bar') as HTMLElement;
			assert.ok(bar);
			assert.strictEqual(bar.classList.contains('knox-gui-input-bar--hidden'), false);
			await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
			await timeout(0);
			assert.strictEqual(document.activeElement, input);
			assert.ok(pin.isConnected);
		} finally {
			HTMLElement.prototype.getBoundingClientRect = original;
		}
	});

	test('floating sent prompt stays two lines until clicked, then expands with a scrollbar', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = {
			id: 'u',
			role: 'user',
			content: Array.from({ length: 12 }, (_, i) => `warning line ${i}`).join('\n'),
		};
		store.patch({ isStreaming: true, history: [user, { id: 'a', role: 'assistant', content: '', thinking: 'planning' }] });
		const host = widget.root.querySelector('[data-testid="floating-sent-host"]') as HTMLElement;
		const composer = host.querySelector('[data-testid="last-user-composer"]') as HTMLElement;
		assert.ok(host);
		assert.ok(composer);
		assert.strictEqual(host.classList.contains('knox-gui-floating-sent-expanded'), false);
		assert.strictEqual(composer.getAttribute('aria-expanded'), 'false');
		const input = host.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
		input.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, button: 0 }));
		assert.ok(host.classList.contains('knox-gui-floating-sent-expanded'));
		assert.strictEqual(composer.getAttribute('aria-expanded'), 'true');
		assert.strictEqual(widget.floatingSentExpanded, true);
		store.patch({ history: [user, { id: 'a', role: 'assistant', content: 'working on it' }] });
		const nextHost = widget.root.querySelector('[data-testid="floating-sent-host"]') as HTMLElement;
		assert.ok(nextHost.classList.contains('knox-gui-floating-sent-expanded'));
		assert.strictEqual(nextHost.querySelector('[data-testid="last-user-composer"]')?.getAttribute('aria-expanded'), 'true');
		await timeout(0);
		const nextInput = nextHost.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
		const nextBox = nextHost.querySelector('.knox-gui-history-editor') as HTMLElement;
		assert.ok(nextInput);
		assert.ok(nextBox);
		nextInput.blur();
		nextBox.dispatchEvent(new FocusEvent('focusout', { bubbles: true, relatedTarget: widget.root }));
		assert.strictEqual(widget.floatingSentExpanded, false);
		assert.strictEqual(nextHost.classList.contains('knox-gui-floating-sent-expanded'), false);
		assert.strictEqual(nextHost.querySelector('[data-testid="last-user-composer"]')?.getAttribute('aria-expanded'), 'false');
		assert.strictEqual(nextInput.contentEditable, 'false');
		store.patch({
			isStreaming: false,
			sessionTitle: 'done-chat',
			history: [user, { id: 'a', role: 'assistant', content: 'done' }],
		});
		const idleHost = widget.root.querySelector('[data-testid="floating-sent-host"]') as HTMLElement;
		assert.strictEqual(widget.floatingSentExpanded, false);
		assert.strictEqual(idleHost?.classList.contains('knox-gui-floating-sent-expanded'), false);
	});

	test('streaming token patches wait out a pointer drag so the selection can finish', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'hi' };
		store.patch({ isStreaming: true, history: [user, { id: 'a', role: 'assistant', content: 'hello' }] });
		assert.ok(widget.root.querySelector('.knox-gui-stream-body')?.textContent?.includes('hello'));
		widget.pointerHeld = true;
		store.patch({ history: [user, { id: 'a', role: 'assistant', content: 'hello world' }] });
		assert.ok(!(widget.root.querySelector('.knox-gui-stream-body')?.textContent ?? '').includes('world'));
		assert.strictEqual(widget.pendingLivePatch, true);
		widget.pointerHeld = false;
		widget.flushPendingLivePatch();
		assert.ok(widget.root.querySelector('.knox-gui-stream-body')?.textContent?.includes('hello world'));
		assert.strictEqual(widget.pendingLivePatch, false);
	});

	test('thinking placeholder is a compact line without an empty reply body', async () => {
		const { widget, store } = await mount();
		store.patch({
			isStreaming: true,
			thinkingPlaceholder: true,
			history: [
				{ id: 'u', role: 'user', content: 'hi' },
				{ id: 'a', role: 'assistant', content: '' },
			],
		});
		const card = widget.root.querySelector('.knox-gui-msg.assistant') as HTMLElement;
		assert.ok(card?.querySelector('[data-testid="knox-gui-thinking-indicator"]')?.textContent?.includes('Thinking'));
		assert.strictEqual(card.querySelector('.knox-gui-stream-body'), null);
		assert.strictEqual(card.querySelector('.knox-gui-msg-actions-slot'), null);

		store.patch({
			history: [
				{ id: 'u', role: 'user', content: 'hi' },
				{
					id: 'a',
					role: 'assistant',
					content: '',
					thinking: Array.from({ length: 16 }, (_, i) => `step ${i}`).join('\n'),
					thinkingActive: true,
					toolCalls: [{ id: 't', name: 'builtin_edit_file', arguments: '{"filepath":"src/main.rs"}', status: 'generating' as const }],
				},
			],
		});
		assert.ok(widget.root.querySelector('.knox-gui-reasoning-header.thinking'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-reasoning-body'), null, 'tools collapse thinking to a chip');
		assert.strictEqual(widget.root.querySelector('.knox-gui-thinking-indicator'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-stream-body'), null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-tool"]'));
	});

	test('C-13 streaming keeps finished blocks, heals the live one, and reasoning fences get a toolbar', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'hi' };
		store.patch({ isStreaming: true, history: [user, { id: 'a', role: 'assistant', content: 'para one\n\npara **two' }] });
		const body = () => widget.root.querySelector<HTMLElement>('.knox-gui-stream-body')!;
		const first = body().firstElementChild;
		assert.ok(body().querySelector('strong')?.textContent?.includes('two'));
		store.patch({ history: [user, { id: 'a', role: 'assistant', content: 'para one\n\npara **two** and more' }] });
		assert.strictEqual(body().firstElementChild, first);
		assert.ok(body().textContent?.includes('and more'));
		store.patch({ isStreaming: false, history: [user, { id: 'a', role: 'assistant', content: 'done', thinking: 'plan\n```ts\nconst x = 1;\n```', thinkingCollapsed: false, thinkingActive: true }] });
		const reasoning = widget.root.querySelector<HTMLElement>('.knox-gui-reasoning-body')!;
		assert.ok(reasoning.querySelector('.knox-gui-code-actions'));
		assert.ok(reasoning.classList.contains('no-scroll'));
		assert.ok(widget.root.querySelector('.knox-gui-reasoning-header.thinking')?.textContent?.includes('Thinking'));
		assert.ok(!widget.root.querySelector('.knox-gui-reasoning-header.thinking')?.textContent?.includes('Thinking...'));
	});

	test('streaming patches live reasoning, closed fences drop the generating bar, and tools sit beside the reply', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'go' };
		store.patch({
			isStreaming: true,
			history: [user, { id: 'a', role: 'assistant', content: '', thinking: 'first', thinkingCollapsed: false, thinkingActive: true }],
		});
		assert.ok(widget.root.querySelector('.knox-gui-reasoning-body')?.textContent?.includes('first'));
		const reasoning = widget.root.querySelector('.knox-gui-reasoning');
		const anchor = widget.root.querySelector('[data-testid="stream-anchor"]');
		store.patch({
			history: [user, { id: 'a', role: 'assistant', content: '', thinking: 'first then more', thinkingCollapsed: false, thinkingActive: true }],
		});
		assert.ok(widget.root.querySelector('.knox-gui-reasoning-body')?.textContent?.includes('first then more'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-reasoning'), reasoning);
		assert.strictEqual(widget.root.querySelector('[data-testid="stream-anchor"]'), anchor);

		store.patch({
			isStreaming: true,
			history: [user, { id: 'a', role: 'assistant', content: '```ts app.ts\nconst x = 1' }],
		});
		const codeScroll = widget.root.querySelector('.knox-gui-code-scroll');
		assert.ok(codeScroll?.classList.contains('generating'));
		store.patch({
			history: [user, { id: 'a', role: 'assistant', content: '```ts app.ts\nconst x = 12' }],
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-code-scroll'), codeScroll);
		assert.ok(codeScroll?.textContent?.includes('const x = 12'));

		store.patch({
			isStreaming: true,
			history: [user, { id: 'a', role: 'assistant', content: '```ts app.ts\nconst x = 1;\n```\nmore' }],
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-code-scroll'), codeScroll);
		assert.ok(!widget.root.querySelector('.knox-gui-code-scroll.generating'));

		store.patch({
			isStreaming: true,
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: '',
				thinking: 'still thinking',
				thinkingCollapsed: false,
				thinkingActive: true,
				toolCalls: [{ id: 't', name: 'builtin_read_file', arguments: '{}', status: 'calling' as const }],
			}],
		});
		const liveStep = widget.root.querySelector('.knox-gui-step');
		const liveTool = widget.root.querySelector('[data-testid="knox-gui-tool"]');
		assert.ok(liveStep);
		assert.ok(liveTool);
		store.patch({
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: '',
				thinking: 'still thinking harder',
				thinkingCollapsed: false,
				thinkingActive: true,
				toolCalls: [{ id: 't', name: 'builtin_read_file', arguments: '{}', status: 'calling' as const, output: 'file body' }],
			}],
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-step'), liveStep);
		assert.ok(widget.root.querySelector('.knox-gui-reasoning-body')?.textContent?.includes('still thinking harder'));

		store.patch({
			isStreaming: false,
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: 'done',
				toolCalls: [{ id: 't', name: 'builtin_read_file', arguments: '{}', status: 'done' as const }],
			}],
		});
		const step = widget.root.querySelector('.knox-gui-step');
		const tool = widget.root.querySelector('[data-testid="knox-gui-tool"]');
		assert.ok(step);
		assert.ok(tool);
		assert.ok(step && tool && !step.contains(tool));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-main-sent-frame"]'));
		assert.ok(widget.root.querySelector('.knox-gui-body-chat'));
	});

	test('streaming patches live reasoning, closed fences drop the generating bar, and tools sit beside the reply', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'run it' };
		store.patch({
			isStreaming: true,
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: 'para one',
				toolCalls: [{ id: 'term', name: 'builtin_run_terminal_command', arguments: '{"command":"ls"}', status: 'calling', parsedArgs: { command: 'ls' } }],
			}],
		});
		const reply = widget.root.querySelector('.knox-gui-stream-body')!;
		const firstMd = reply.querySelector('.rendered-markdown');
		const term = widget.root.querySelector('[data-testid="knox-gui-term"]');
		assert.ok(firstMd);
		assert.ok(term);
		store.patch({
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: 'para one\n\npara two **still',
				toolCalls: [{
					id: 'term',
					name: 'builtin_run_terminal_command',
					arguments: '{"command":"ls"}',
					status: 'calling',
					parsedArgs: { command: 'ls' },
					output: 'file-a\n',
				}],
			}],
		});
		assert.strictEqual(reply.querySelector('.rendered-markdown'), firstMd);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-term"]'), term);
		assert.ok(widget.root.querySelector('[data-testid="xterm-output"]')?.textContent?.includes('file-a'));
		store.patch({
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: 'para one\n\npara two **still growing**',
				toolCalls: [{
					id: 'term',
					name: 'builtin_run_terminal_command',
					arguments: '{"command":"ls"}',
					status: 'calling',
					parsedArgs: { command: 'ls' },
					output: 'file-a\nfile-b\n',
				}],
			}],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-term"]'), term);
		assert.ok(widget.root.querySelector('[data-testid="xterm-output"]')?.textContent?.includes('file-b'));
		assert.ok(reply.textContent?.includes('growing'));
		const chevron = widget.root.querySelector('[data-testid="xterm-collapse"]') as HTMLElement;
		assert.ok(chevron);
		chevron.click();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-term"]'), term);
		assert.strictEqual(widget.root.querySelector('.knox-gui-term-body'), null);
		chevron.click();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-term"]'), term);
		assert.ok(widget.root.querySelector('.knox-gui-term-body'));
	});

	test('streaming terminal cards cap at 5 lines and scroll longer output', async () => {
		const { widget, store } = await mount();
		const output = Array.from({ length: 20 }, (_, i) => `line-${i}`).join('\n');
		store.patch({
			isStreaming: true,
			history: [
				{ id: 'u', role: 'user', content: 'run it' },
				{
					id: 'a',
					role: 'assistant',
					content: '',
					toolCalls: [{
						id: 'term',
						name: 'builtin_run_terminal_command',
						arguments: '{"command":"seq 20"}',
						status: 'calling',
						parsedArgs: { command: 'seq 20' },
						output,
					}],
				},
			],
		});
		const body = widget.root.querySelector('.knox-gui-term-body') as HTMLElement | null;
		assert.ok(body);
		assert.strictEqual(body.style.height, `${TERMINAL_BODY_MAX_PX}px`);
		assert.strictEqual(body.style.maxHeight, `${TERMINAL_BODY_MAX_PX}px`);
		assert.strictEqual(body.style.overflowY, 'auto');
		assert.ok(body.classList.contains('knox-gui-term-scroll'));
		assert.ok(widget.root.querySelector('[data-testid="xterm-output"]')?.textContent?.includes('line-19'));
	});

	test('main sent frame matches KnoxInputBox GradientBorder + TipTapEditor layout', async () => {
		const { widget, store } = await mount();
		const frame = widget.root.querySelector('[data-testid="knox-gui-main-sent-frame"]') as HTMLElement | null;
		assert.ok(frame);
		assert.ok(frame.classList.contains('knox-sent-frame'));
		assert.strictEqual(frame.classList.contains('knox-sent-frame--live'), false);
		assert.strictEqual(frame.getAttribute('data-live'), 'false');
		const inner = frame.querySelector(':scope > .knox-sent-frame-inner') as HTMLElement | null;
		assert.ok(inner);
		const wrap = inner.querySelector(':scope > .knox-gui-input-wrap.knox-gui-editor') as HTMLElement | null;
		assert.ok(wrap);
		const editor = wrap.querySelector(':scope > [data-testid="knox-gui-input"]') as HTMLElement | null;
		const bar = wrap.querySelector(':scope > .knox-gui-input-bar') as HTMLElement | null;
		assert.ok(editor);
		assert.ok(editor.getAttribute('aria-label'));
		assert.strictEqual(editor.getAttribute('role'), 'textbox');
		assert.ok(bar);
		assert.ok(editor.compareDocumentPosition(bar) & Node.DOCUMENT_POSITION_FOLLOWING);
		const left = bar.querySelector('.knox-gui-input-bar-left') as HTMLElement | null;
		const right = bar.querySelector('.knox-gui-input-bar-right') as HTMLElement | null;
		assert.ok(left);
		assert.ok(right);
		assert.ok(left.querySelector('.knox-gui-input-bar-icons'));
		assert.ok(left.querySelector('[data-testid="knox-gui-add-context"]'));
		assert.ok(left.querySelector('[data-testid="knox-gui-model-select"]'));
		assert.ok(right.querySelector('[data-testid="knox-gui-send"]'));
		assert.ok(bar.style.fontSize);
		const modelWrap = left.querySelector('.knox-gui-model-wrap');
		assert.ok(modelWrap);
		assert.ok(modelWrap.compareDocumentPosition(right) & Node.DOCUMENT_POSITION_FOLLOWING);

		store.patch({
			mode: 'agent',
			reasoningEfforts: ['minimal', 'low', 'high'],
			reasoningEffort: 'minimal',
			history: [{ id: 'u', role: 'user', content: 'hi' }],
		});
		const liveBar = widget.root.querySelector('.knox-gui-composer .knox-gui-input-bar') as HTMLElement | null;
		assert.ok(liveBar);
		const liveLeft = liveBar.querySelector('.knox-gui-input-bar-left') as HTMLElement;
		const liveRight = liveBar.querySelector('.knox-gui-input-bar-right') as HTMLElement;
		assert.ok(liveLeft.querySelector('[data-testid="knox-gui-reasoning-select"]'));
		assert.ok(liveLeft.querySelector('.knox-gui-effort-wrap'));
		assert.strictEqual(liveRight.querySelector('[data-testid="knox-gui-scroll-top"]'), null);
		assert.strictEqual(liveRight.querySelector('[data-testid="knox-gui-scroll-bottom"]'), null);
		assert.strictEqual(liveRight.querySelector('[data-testid="knox-gui-composer-collapse"]'), null);
		assert.ok(liveRight.querySelector('[data-testid="knox-gui-send"]'));
		const toolbarCenter = widget.root.querySelector('[data-testid="knox-gui-toolbar-center"]') as HTMLElement;
		assert.ok(toolbarCenter);
		assert.ok(toolbarCenter.querySelector('[data-testid="knox-gui-composer-collapse"]')?.querySelector('svg.knox-gui-svg'));
		assert.ok(toolbarCenter.querySelector('[data-testid="knox-gui-scroll-top"]')?.querySelector('svg.knox-gui-svg'));
		assert.ok(toolbarCenter.querySelector('[data-testid="knox-gui-scroll-bottom"]')?.querySelector('svg.knox-gui-svg'));
	});

	test('composer toolbar model, effort, mention, and image follow original InputToolbar', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			if (message.messageType === 'context/loadSubmenuItems' || message.messageType === 'context/getContextItems') {
				return [];
			}
			return {};
		});
		store.patch({
			models: [
				{ title: 'Z.ai: GLM 5.3 Flash', provider: 'knoxchat', model: 'z-ai/glm-5.3-flash', supportedParameters: ['reasoning_effort'] },
				{ title: 'Missing Key', provider: 'knoxchat', model: 'missing', apiKey: '' },
			],
			modelsByRole: {
				chat: [
					{ title: 'Z.ai: GLM 5.3 Flash', provider: 'knoxchat', model: 'z-ai/glm-5.3-flash', supportedParameters: ['reasoning_effort'] },
					{ title: 'Missing Key', provider: 'knoxchat', model: 'missing', apiKey: '' },
				],
				edit: [],
				apply: [],
				viewRead: [],
				realTimeSearch: [],
			},
			modelTitle: 'Z.ai: GLM 5.3 Flash',
			profileType: 'local',
			reasoningEfforts: ['minimal', 'low', 'high'],
			reasoningEffort: 'minimal',
			imagesSupported: true,
		});
		const model = widget.root.querySelector('[data-testid="knox-gui-model-select"]') as HTMLButtonElement;
		assert.ok(model.textContent?.includes('GLM 5.3 Flash'));
		const effort = widget.root.querySelector('[data-testid="knox-gui-reasoning-select"]') as HTMLButtonElement;
		assert.ok(effort.textContent?.includes('Minimal'));
		const send = widget.root.querySelector('[data-testid="knox-gui-send"]') as HTMLButtonElement;
		const modelSvg = model.querySelector('svg.knox-gui-svg') as SVGSVGElement;
		const effortBrain = effort.querySelector('svg.knox-gui-svg') as SVGSVGElement;
		const sendSvg = send.querySelector('svg.knox-gui-svg') as SVGSVGElement;
		assert.ok(modelSvg);
		assert.ok(effortBrain);
		assert.ok(sendSvg);
		assert.strictEqual(modelSvg.getAttribute('width'), '12');
		assert.strictEqual(effortBrain.getAttribute('width'), '12');
		assert.strictEqual(sendSvg.getAttribute('width'), '12');
		const toolbar = widget.root.querySelector('.knox-gui-composer .knox-gui-input-bar');
		assert.ok(toolbar);
		assert.ok(toolbar.querySelector('.knox-gui-input-bar-left')?.contains(model));
		assert.ok(toolbar.querySelector('.knox-gui-input-bar-left')?.contains(effort));
		assert.ok(toolbar.querySelector('.knox-gui-input-bar-right')?.contains(send));
		model.click();
		const menu = widget.root.querySelector('[data-testid="knox-gui-model-menu"]') as HTMLElement;
		assert.ok(menu);
		assert.ok(menu.classList.contains('knox-gui-popover-anchored'));
		assert.strictEqual(menu.parentElement, widget.root);
		const missing = Array.from(menu.querySelectorAll('[role="option"]')).find(el => el.textContent?.includes('Missing Key')) as HTMLElement;
		assert.ok(missing);
		assert.strictEqual(missing.getAttribute('aria-disabled'), 'true');
		missing.click();
		assert.strictEqual(store.state.modelTitle, 'Z.ai: GLM 5.3 Flash');
		assert.ok(menu.querySelector('.knox-gui-model-add'));
		assert.ok(menu.querySelector('.knox-gui-model-delete'));
		assert.ok(menu.querySelector('.knox-gui-model-config'));

		(widget.root.querySelector('[data-testid="knox-gui-reasoning-select"]') as HTMLButtonElement).click();
		const effortMenu = widget.root.querySelector('[data-testid="knox-gui-effort-menu"]') as HTMLElement;
		assert.ok(effortMenu);
		assert.ok(effortMenu.classList.contains('knox-gui-popover-anchored'));
		assert.strictEqual(effortMenu.parentElement, widget.root);
		const high = Array.from(effortMenu.querySelectorAll('button')).find(el => (el.textContent ?? '').includes('High')) as HTMLButtonElement;
		assert.ok(high);
		high.click();
		assert.strictEqual(store.state.reasoningEffort, 'high');
		assert.ok(posted.some(entry => entry.type === 'ui/updateReasoningEffortPrefs'));

		assert.ok(widget.root.querySelector('[data-testid="knox-gui-attach-image"]'));
		const file = widget.root.querySelector('.knox-gui-file') as HTMLInputElement;
		assert.ok(file);
		assert.strictEqual(file.multiple, true);
		assert.ok(file.accept.includes('.png'));
		assert.ok(file.closest('.knox-gui-attach-wrap'));

		(widget.root.querySelector('[data-testid="knox-gui-add-context"]') as HTMLButtonElement).click();
		assert.strictEqual(store.state.mentionOpen, true);
		assert.ok(JSON.stringify(store.state.inputDoc).includes('@'));
	});

	test('empty model picker opens Settings Models instead of the Add Model dropdown', async () => {
		const { widget, store, commands } = await mount();
		store.patch({ profileType: 'local', models: [], modelsByRole: { chat: [], edit: [], apply: [], viewRead: [], realTimeSearch: [] } });
		const model = widget.root.querySelector('[data-testid="knox-gui-model-select"]') as HTMLButtonElement;
		assert.ok(model);
		assert.ok(model.textContent?.includes('Select Model'));
		assert.strictEqual(model.getAttribute('aria-haspopup'), null);
		model.click();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-model-menu"]'), null);
		assert.strictEqual(store.state.settingsTab, 'models');
		assert.strictEqual(store.state.addModelBulk, true);
		assert.ok(commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-add-model-catalog"]'), null);
	});

	test('empty chat with a model does not show Try sample prompt chips', async () => {
		const { widget, store } = await mount();
		store.patch({
			history: [],
			models: [{ title: 'Local Llama', provider: 'ollama', model: 'llama3' }],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="sample-prompts"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-sample-prompts'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-sample-prompt'), null);
	});

	test('custom config.yaml models still open the model dropdown instead of Settings Models', async () => {
		const { widget, store, commands } = await mount();
		store.patch({
			profileType: 'local',
			models: [{ title: 'Local Llama', provider: 'ollama', model: 'llama3' }],
			modelsByRole: { chat: [], edit: [], apply: [], viewRead: [], realTimeSearch: [] },
		});
		const model = widget.root.querySelector('[data-testid="knox-gui-model-select"]') as HTMLButtonElement;
		assert.ok(model.textContent?.includes('Local Llama'));
		assert.strictEqual(model.getAttribute('aria-haspopup'), 'listbox');
		model.click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-model-menu"]'));
		assert.strictEqual(store.state.settingsTab, 'general');
		assert.ok(!commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
		assert.ok(widget.root.querySelector('.knox-gui-model-add'));
	});

	test('composer section toggles hidden/shown, keeps the draft, and reveals itself for @ mentions', async () => {
		const { widget, store } = await mount();
		const collapsible = () => widget.root.querySelector('[data-testid="knox-gui-composer-collapsible"]') as HTMLElement;
		assert.strictEqual(collapsible().dataset.collapsed, 'false');
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-composer-dock"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-composer-collapse"]')?.getAttribute('aria-expanded'), 'true');

		store.setInputDoc(inputDocFromPlainText('keep me'));
		// The composer may re-render on input; always grab the live button.
		(widget.root.querySelector('[data-testid="knox-gui-composer-collapse"]') as HTMLButtonElement).click();
		assert.strictEqual(widget.composerCollapsed, true);
		assert.strictEqual(collapsible().dataset.collapsed, 'true');
		assert.strictEqual(collapsible().querySelector<HTMLElement>('.knox-gui-composer-collapsible-inner')?.inert, true);
		assert.ok(collapsible().classList.contains('is-collapsing'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-composer-dock"]'));
		assert.ok(widget.root.querySelector('.knox-gui-composer-dock-badge'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-composer-expand"] svg.knox-gui-svg'));
		assert.ok(store.state.input.includes('keep me'));

		// Folded and settled, the composer floats over the transcript so only the dock remains.
		const composerEl = widget.root.querySelector('[data-testid="full-composer"]') as HTMLElement;
		assert.strictEqual(composerEl.classList.contains('is-floating'), false);
		await timeout(450);
		assert.strictEqual(composerEl.classList.contains('is-floating'), true);

		(widget.root.querySelector('[data-testid="knox-gui-composer-expand"]') as HTMLButtonElement).click();
		assert.strictEqual((widget.root.querySelector('[data-testid="full-composer"]') as HTMLElement).classList.contains('is-floating'), false);
		assert.strictEqual(widget.composerCollapsed, false);
		assert.strictEqual(collapsible().dataset.collapsed, 'false');
		assert.ok(collapsible().classList.contains('is-expanding'));
		assert.ok(store.state.input.includes('keep me'));

		widget.setComposerCollapsed(true);
		assert.strictEqual(widget.composerCollapsed, true);
		store.patch({ mentionOpen: true, inputFocused: true });
		assert.strictEqual(widget.composerCollapsed, false);
	});

	test('collapsed composer dock shows dynamic scroll-to-top/bottom buttons', async () => {
		const { widget, store } = await mount();
		store.patch({ history: [{ id: 'u', role: 'user', content: 'hi' }] });
		assert.ok(widget.root.querySelector('.knox-gui-toolbar [data-testid="knox-gui-scroll-top"]'));
		assert.ok(widget.root.querySelector('.knox-gui-toolbar [data-testid="knox-gui-scroll-bottom"]'));
		assert.ok(widget.root.querySelector('.knox-gui-toolbar [data-testid="knox-gui-composer-collapse"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input-bar [data-testid="knox-gui-scroll-top"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-input-bar [data-testid="knox-gui-composer-collapse"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-composer-dock"]'), null);

		widget.setComposerCollapsed(true);
		const dock = widget.root.querySelector('[data-testid="knox-gui-composer-dock"]') as HTMLElement;
		assert.ok(dock);
		assert.ok(dock.querySelector('[data-testid="knox-gui-scroll-top"]')?.querySelector('svg.knox-gui-svg'));
		assert.ok(dock.querySelector('[data-testid="knox-gui-scroll-bottom"]')?.querySelector('svg.knox-gui-svg'));
		assert.ok(dock.querySelector('[data-testid="knox-gui-scroll-top"]')?.classList.contains('knox-gui-composer-orb'));
		assert.ok(dock.querySelector('[data-testid="knox-gui-scroll-bottom"]')?.classList.contains('knox-gui-composer-orb'));
		assert.ok(dock.querySelector('.knox-gui-composer-dock-end'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input-bar [data-testid="knox-gui-scroll-top"]'), null);
		assert.strictEqual(widget.scrollTopBtn, dock.querySelector('[data-testid="knox-gui-scroll-top"]'));
		assert.strictEqual(widget.scrollBottomBtn, dock.querySelector('[data-testid="knox-gui-scroll-bottom"]'));

		// A short "hi" transcript sits at the top, so the dock button is disabled and
		// `.click()` would not fire. Drive the same handlers the buttons are wired to.
		widget.scrollTranscript('top');
		assert.strictEqual(widget.autoScrollEnabled, false);
		widget.scrollTranscript('bottom');
		assert.strictEqual(widget.autoScrollEnabled, true);

		widget.setComposerCollapsed(false);
		assert.ok(widget.root.querySelector('.knox-gui-toolbar [data-testid="knox-gui-scroll-top"]'));
		assert.ok(widget.root.querySelector('.knox-gui-toolbar [data-testid="knox-gui-scroll-bottom"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input-bar [data-testid="knox-gui-scroll-top"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-composer-dock"] [data-testid="knox-gui-scroll-top"]'), null);

		widget.setComposerCollapsed(true);
		store.patch({ history: [] });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-composer-dock"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-composer-dock"] [data-testid="knox-gui-scroll-top"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-composer-dock"] [data-testid="knox-gui-scroll-bottom"]'), null);
	});

	test('Gathering context shows on the agent meter, not below the input', async () => {
		const { widget, store } = await mount();
		store.patch({
			mode: 'agent',
			isStreaming: true,
			isGatheringContext: true,
			history: [
				{ id: 'u', role: 'user', content: 'hello', createdAt: new Date().toISOString() },
				{ id: 'a', role: 'assistant', content: '' },
			],
		});
		const loading = widget.root.querySelector('[data-testid="agent-turn-meter-loading"]');
		assert.ok(loading);
		assert.ok(loading.textContent?.includes('Gathering context'));
		const editor = widget.root.querySelector('[data-testid="knox-gui-input"]');
		assert.ok(editor);
		const meter = widget.root.querySelector('[data-testid="agent-turn-meter"]');
		assert.ok(meter);
		assert.ok(meter.compareDocumentPosition(editor) & Node.DOCUMENT_POSITION_FOLLOWING);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-context-peek"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="context-items-peek"]'), null);

		store.patch({
			contextItems: [{ name: 'foo.ts', content: 'export const n = 1;', uri: 'file:///foo.ts' }],
		});
		const peek = widget.root.querySelector('[data-testid="knox-gui-context-peek"]');
		assert.ok(peek);
		assert.ok(!peek.textContent?.includes('Gathering context'));
		assert.ok(peek.textContent?.includes('related context'));
		const liveEditor = widget.root.querySelector('[data-testid="knox-gui-input"]');
		assert.ok(liveEditor);
		assert.ok(liveEditor.compareDocumentPosition(peek) & Node.DOCUMENT_POSITION_FOLLOWING);
		assert.ok(widget.root.querySelector('[data-testid="agent-turn-meter-loading"]')?.textContent?.includes('Gathering context'));
	});

	test('Thinking and Loading stay off the composer; collapsed dock still cancels', async () => {
		const posted: string[] = [];
		const { widget, store } = await mount(message => {
			posted.push(message.messageType);
			return {};
		});
		const calling: IKnoxGuiHistoryItem = {
			id: 'a1',
			role: 'assistant',
			content: '',
			toolCalls: [{ id: 't1', name: 'builtin_run_terminal_command', arguments: '{}', status: 'calling' }],
		};
		store.patch({ isStreaming: true, history: [calling] });
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-chat-tool-buttons"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="tool-thinking"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="tool-calling-cancel"]'), null);
		assert.ok(widget.root.querySelector('.knox-gui-meter'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-send"]')?.classList.contains('knox-gui-cancel'));

		widget.setComposerCollapsed(true);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-chat-tool-buttons"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="tool-calling-cancel"]'), null);
		const dockCancel = widget.root.querySelector('[data-testid="knox-gui-dock-cancel"]') as HTMLButtonElement;
		assert.ok(dockCancel);
		await timeout(450);
		assert.ok((widget.root.querySelector('[data-testid="full-composer"]') as HTMLElement).classList.contains('is-floating'));

		store.patch({
			history: [{
				id: 'a1',
				role: 'assistant',
				content: '',
				toolCalls: [{ id: 't1', name: 'builtin_edit_file', arguments: '{}', status: 'generating' }],
			}],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="tool-thinking"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-chat-tool-buttons"]'), null);
		assert.ok((widget.root.querySelector('[data-testid="full-composer"]') as HTMLElement).classList.contains('is-floating'));

		posted.length = 0;
		const liveCancel = widget.root.querySelector('[data-testid="knox-gui-dock-cancel"]') as HTMLButtonElement;
		assert.ok(liveCancel);
		liveCancel.click();
		await timeout(0);
		assert.ok(posted.includes('abort'));
		assert.ok(posted.includes('tools/cancel'));
		assert.strictEqual(store.state.isStreaming, false);
	});

	test('Send and Cancel follow live generation, including hide-panel and leftover thinking', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'Use rust to create a snake game' };
		store.patch({
			history: [user, { id: 'a', role: 'assistant', content: 'hello' }],
			isStreaming: false,
		});
		const send = () => widget.root.querySelector('[data-testid="knox-gui-send"]') as HTMLButtonElement | null;
		assert.ok(send());
		assert.strictEqual(send()?.classList.contains('knox-gui-cancel'), false);

		store.patch({
			isStreaming: true,
			history: [user, { id: 'a', role: 'assistant', content: 'hello world' }],
		});
		assert.ok(send()?.classList.contains('knox-gui-cancel'), 'token-only isStreaming flip must swap Send to Cancel');

		store.patch({
			isStreaming: false,
			history: [user, { id: 'a', role: 'assistant', content: '', thinking: 'Signals: game', thinkingActive: true, thinkingCollapsed: false }],
		});
		assert.ok(send()?.classList.contains('knox-gui-cancel'), 'live thinking is cancelable even if isStreaming was dropped');

		widget.setComposerCollapsed(true);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-dock-cancel"]'), 'hide-panel dock shows Cancel while thinking');

		store.patch({
			isStreaming: false,
			history: [user, { id: 'a', role: 'assistant', content: '', thinking: 'Signals: game; loop', thinkingActive: true, thinkingCollapsed: false }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-dock-cancel"]'), 'hide-panel Cancel stays as thinking grows');

		store.patch({
			isStreaming: true,
			history: [user, { id: 'a', role: 'assistant', content: 'almost', thinking: 'Signals: game; loop', thinkingActive: false }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-dock-cancel"]'));

		store.patch({
			isStreaming: false,
			history: [user, { id: 'a', role: 'assistant', content: 'done', thinking: 'Signals: game; loop', thinkingActive: false }],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-dock-cancel"]'), null, 'dock Cancel leaves when the turn is idle');
		widget.setComposerCollapsed(false);
		assert.ok(send());
		assert.strictEqual(send()?.classList.contains('knox-gui-cancel'), false);
	});

	test('mention ArrowUp/Down select after @ opens without a full re-render', async () => {
		const { widget, store } = await mount();
		await widget.controller.loadMentions('');
		await timeout(0);
		const options = widget.root.querySelectorAll('[data-testid="context-provider-dropdown-item"]');
		assert.ok(options.length > 1);
		const key = (k: string) => new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true });
		const start = store.state.suggestSelected;
		widget.onEditorKeyDown(key('ArrowDown'));
		assert.strictEqual(store.state.suggestSelected, (start + 1) % options.length);
		widget.onEditorKeyDown(key('ArrowDown'));
		assert.strictEqual(store.state.suggestSelected, (start + 2) % options.length);
		widget.onEditorKeyDown(key('ArrowUp'));
		assert.strictEqual(store.state.suggestSelected, (start + 1) % options.length);
	});

	test('chat and thinking markdown use native highlighting styles', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'go' };
		store.patch({
			isStreaming: true,
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: 'Use `App.tsx` and **bold**.\n\n- item one',
				thinking: '- `signup-confirm`\n- **Create account**',
				thinkingCollapsed: false,
				thinkingActive: true,
			}],
		});
		const reply = widget.root.querySelector('.knox-gui-stream-body');
		assert.ok(reply?.querySelector('.rendered-markdown.styled-markdown-preview'));
		assert.ok(reply?.querySelector('code')?.textContent?.includes('App.tsx'));
		assert.ok(reply?.querySelector('strong')?.textContent?.includes('bold'));
		assert.ok(Array.from(reply?.querySelectorAll('li') ?? []).some(el => el.textContent?.includes('item one')));
		const thinking = widget.root.querySelector('.knox-gui-reasoning-content .rendered-markdown');
		assert.ok(thinking);
		assert.ok(thinking?.querySelector('code')?.textContent?.includes('signup-confirm'));
		assert.ok(thinking?.querySelector('strong')?.textContent?.includes('Create account'));
		assert.ok(thinking?.querySelectorAll('li').length === 2);
	});

	test('streaming strips leaked tool markup, heals tables, and live-patches file tool code', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'go' };
		store.patch({
			isStreaming: true,
			history: [user, { id: 'a', role: 'assistant', content: 'hello\n< | DSML |  calls>\nsecret' }],
		});
		const leaked = widget.root.querySelector('.knox-gui-stream-body')?.textContent ?? '';
		assert.ok(leaked.includes('hello'));
		assert.ok(!leaked.includes('DSML'));
		assert.ok(!leaked.includes('secret'));

		store.patch({
			history: [user, { id: 'a', role: 'assistant', content: '| col |\n| --- |\n| val' }],
		});
		assert.ok(widget.root.querySelector('.knox-gui-stream-body table'));

		store.patch({
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: '',
				toolCalls: [{
					id: 't',
					name: 'builtin_write_file',
					arguments: '{"filepath":"a.ts","contents":"const x = 1"}',
					status: 'generating',
					parsedArgs: { filepath: 'a.ts', contents: 'const x = 1' },
				}],
			}],
		});
		const tool = widget.root.querySelector('[data-testid="knox-gui-tool"]');
		const code = widget.root.querySelector('.knox-gui-code-scroll');
		assert.ok(tool);
		assert.ok(code);
		store.patch({
			history: [user, {
				id: 'a',
				role: 'assistant',
				content: '',
				toolCalls: [{
					id: 't',
					name: 'builtin_write_file',
					arguments: '{"filepath":"a.ts","contents":"const x = 12"}',
					status: 'generating',
					parsedArgs: { filepath: 'a.ts', contents: 'const x = 12' },
				}],
			}],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-tool"]'), tool);
		assert.strictEqual(widget.root.querySelector('.knox-gui-code-scroll'), code);
		assert.ok(code?.textContent?.includes('const x = 12'));

		store.patch({
			history: [user, { id: 'a', role: 'assistant', content: 'Use `App.tsx`.\n\n```ts app.ts\nconst y = 1' }],
		});
		const liveFence = widget.root.querySelector('[data-testid="syntax-highlighted-pre"]');
		assert.ok(liveFence?.classList.contains('generating'));
		assert.ok(liveFence?.querySelector('.monaco-tokenized-source, .knox-gui-code-line'));
		assert.ok(widget.root.querySelector('.knox-gui-streaming-cursor'));
		store.patch({
			isStreaming: false,
			history: [user, { id: 'a', role: 'assistant', content: 'Use `App.tsx`.\n\n```ts app.ts\nconst y = 1;\n```' }],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="syntax-highlighted-pre"]'), liveFence);
		assert.ok(!widget.root.querySelector('.knox-gui-code-scroll.generating'));
		assert.ok(widget.root.querySelector('.knox-gui-msg-actions:not(.knox-gui-msg-actions-slot)'));
	});

	test('response actions use original restore, trash, and copy icons in primary color', async () => {
		const { widget, store } = await mount();
		store.patch({
			isStreaming: false,
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{ id: 'a', role: 'assistant', content: 'done', checkpointId: 'cp12345678' },
			],
		});
		const restore = widget.root.querySelector('[data-testid="checkpoint-restore-button-1"]');
		const del = widget.root.querySelector('[data-testid="delete-button-1"]');
		const copy = widget.root.querySelector('.knox-gui-msg-actions [data-copied]');
		const restoreSvg = restore?.querySelector('svg.knox-gui-svg') as SVGSVGElement | null;
		const delSvg = del?.querySelector('svg.knox-gui-svg') as SVGSVGElement | null;
		const copySvg = copy?.querySelector('svg.knox-gui-svg') as SVGSVGElement | null;
		assert.ok(restoreSvg?.innerHTML.includes('M12 21q-3.15'));
		assert.ok(!restore?.querySelector('.codicon'));
		assert.ok(delSvg?.innerHTML.includes('M20 6h-4V5'));
		assert.ok(!del?.classList.contains('knox-gui-delete-orange'));
		assert.ok(copySvg?.innerHTML.includes('9.667'));
		assert.deepStrictEqual(
			[restoreSvg, delSvg, copySvg].map(svg => ({ w: svg?.getAttribute('width'), h: svg?.getAttribute('height') })),
			[{ w: '14', h: '14' }, { w: '14', h: '14' }, { w: '14', h: '14' }],
		);
		assert.strictEqual(restoreSvg?.getAttribute('viewBox'), '2.5 3.5 19 18');
		assert.strictEqual(delSvg?.getAttribute('viewBox'), '3 2 18 20');
		assert.strictEqual(copySvg?.getAttribute('viewBox'), '0 0 24 24');
	});

	test('code block hover and file toolbars copy/apply/insert the live fence', async () => {
		const { widget, store } = await mount();
		const posts: Array<{ type: string; data: unknown }> = [];
		const orig = widget.controller.messenger.post.bind(widget.controller.messenger);
		widget.controller.messenger.post = ((type: string, data?: unknown) => {
			posts.push({ type, data });
			return orig(type, data);
		}) as typeof orig;

		store.patch({
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{ id: 'a', role: 'assistant', content: '```diff\n+ const name = 1;\n```' },
			],
		});
		const hoverBox = widget.root.querySelector('[data-testid="step-container-pre-action-buttons"]') as HTMLElement | null;
		assert.ok(hoverBox?.classList.contains('knox-gui-code-generic'));
		const hover = hoverBox?.querySelector('.knox-gui-code-hover') as HTMLElement | null;
		assert.ok(hover);
		assert.ok(hover.querySelector('.knox-gui-apply'));
		assert.ok(hover.querySelector('[data-copied]'));
		(hover.querySelector('.knox-gui-apply') as HTMLButtonElement).click();
		assert.ok(posts.some(post => post.type === 'applyToFile' && JSON.stringify(post.data).includes('const name = 1')));
		posts.length = 0;
		const insert = hover.querySelector('.knox-gui-code-hover-btn:not(.knox-gui-apply)') as HTMLButtonElement | null;
		assert.ok(insert);
		insert.click();
		assert.ok(posts.some(post => post.type === 'insertAtCursor' && JSON.stringify(post.data).includes('const name = 1')));
		posts.length = 0;
		(hover.querySelector('[data-copied]') as HTMLButtonElement).click();
		assert.ok(posts.some(post => post.type === 'copyText' && JSON.stringify(post.data).includes('const name = 1')));

		store.patch({
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{ id: 'a', role: 'assistant', content: '```ts app.ts\nexport const x = 1;\n```' },
			],
		});
		const fileBox = widget.root.querySelector('[data-testid="step-container-pre-toolbar"]');
		assert.ok(fileBox);
		assert.ok(fileBox.querySelector('.knox-gui-copy-code'));
		assert.ok(fileBox.querySelector('.knox-gui-apply'));
		(fileBox.querySelector('.knox-gui-apply') as HTMLButtonElement).click();
		assert.ok(posts.some(post => post.type === 'applyToFile' && JSON.stringify(post.data).includes('export const x = 1')));
	});

	test('I-09 shortcut hints render one kbd per key with the platform meta key', async () => {
		const { widget, store } = await mount();
		store.patch({ overlay: 'history', historySessions: [] });
		const keys = Array.from(widget.root.querySelectorAll('.knox-gui-history-empty kbd')).map(el => el.textContent);
		assert.deepStrictEqual(keys, [isMacintosh ? '⌘' : 'Ctrl', 'L']);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-mode-select"]'));
		const footer = widget.root.querySelector('.knox-gui-history-footer');
		assert.ok(footer?.textContent);
		assert.ok(footer?.querySelector('.knox-gui-history-footer-icon svg.knox-gui-svg'));
		assert.ok(widget.root.querySelector('.knox-gui-toolbar-left')?.classList.contains('knox-gui-xs-hide'));
	});

	function historyWithTool(tool: IKnoxGuiToolCall): IKnoxGuiHistoryItem[] {
		return [
			{ id: 'u', role: 'user', content: 'go' },
			{ id: 'a', role: 'assistant', content: '', toolCalls: [tool] },
		];
	}

	test('KN-373 specialized tool cards render without xterm', async () => {
		const { widget, store } = await mount();

		store.patch({
			history: historyWithTool({
				id: 'term',
				name: 'builtin_build',
				arguments: '{"action":"test"}',
				status: 'done',
				parsedArgs: { action: 'test' },
				outputItems: [{ name: 'Build', content: 'Compiling foo\nFinished test' }],
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-term"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="xterm-command"]')?.textContent, 'cargo test');
		assert.ok(widget.root.querySelector('[data-testid="xterm-output"]')?.textContent?.includes('Compiling foo'));
		assert.strictEqual(widget.root.querySelector('.xterm'), null);

		store.patch({
			history: historyWithTool({
				id: 'search',
				name: 'builtin_exact_search',
				arguments: '{"query":"hit"}',
				status: 'done',
				parsedArgs: { query: 'hit' },
				outputItems: [{ name: 'Search', content: 'src/a.ts\n10:const hit = 1;\n11-const skip = 2;' }],
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-search"]'));
		assert.ok(widget.root.querySelector('.knox-gui-search-query')?.textContent?.includes('hit'));
		assert.ok(widget.root.querySelector('.knox-gui-search-line.match'));
		assert.ok(widget.root.querySelector('.knox-gui-search-line:not(.match)'));

		store.patch({
			history: historyWithTool({
				id: 'search-args',
				name: 'builtin_exact_search',
				arguments: '{"query":"signup-name"}',
				status: 'done',
				outputItems: [{ name: 'Search Results', description: 'Exact search results for "signup-name" - No matches found', content: 'No matches found' }],
			}),
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-search-query')?.textContent, 'signup-name');
		assert.ok(widget.root.querySelector('.knox-gui-search-empty')?.textContent?.includes('No matches found'));
		assert.ok(!widget.root.querySelector('.knox-gui-search-query')?.textContent?.includes('\uE000'));

		store.patch({
			history: historyWithTool({
				id: 'search-ansi',
				name: 'builtin_exact_search',
				arguments: '{"query":"\\u001b[31mfoo\\u001b[0m"}',
				status: 'done',
				parsedArgs: { query: '\u001b[31mfoo\u001b[0m' },
				outputItems: [{ name: 'Search Results', content: 'No matches found' }],
			}),
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-search-query')?.textContent, 'foo');

		store.patch({
			history: historyWithTool({
				id: 'repo',
				name: 'builtin_view_repo_map',
				arguments: '{}',
				status: 'done',
				outputItems: [{ name: 'repo map', description: 'repo structure', content: 'src/main.ts\nsrc/lib.rs' }],
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-repo-map"]'));
		assert.ok(widget.root.querySelector('[data-testid="repo-map-static"]')?.textContent?.includes('main.ts'));

		store.patch({
			history: historyWithTool({
				id: 'create',
				name: 'builtin_create_new_file',
				arguments: '{"filepath":"src/new.ts","contents":"export const x = 1;"}',
				status: 'done',
				parsedArgs: { filepath: 'src/new.ts', contents: 'export const x = 1;' },
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-create-file"]'));
		assert.ok(widget.root.querySelector('[data-testid="clickable-file-path"]')?.textContent?.includes('new.ts'));

		store.patch({
			history: historyWithTool({
				id: 'task',
				name: 'builtin_task',
				arguments: '{"profile":"explore","prompt":"Find the auth entrypoint"}',
				status: 'done',
				parsedArgs: { profile: 'explore', prompt: 'Find the auth entrypoint' },
				output: 'auth.rs:12',
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-subagent"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-subagent"]')?.getAttribute('data-subagent-profile'), 'explore');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-subagent-meta"]')?.textContent?.includes('Find the auth entrypoint'));

		store.patch({
			history: historyWithTool({
				id: 'task-live',
				name: 'builtin_task',
				arguments: '{"profile":"explore","prompt":"Find the auth entrypoint"}',
				status: 'calling',
				parsedArgs: { profile: 'explore', prompt: 'Find the auth entrypoint' },
				output: 'task_child_1: started\ntask_child_1: step 1: builtin_read_file',
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-subagent-progress"]')?.textContent?.includes('builtin_read_file'));

		store.patch({
			history: historyWithTool({
				id: 'ask',
				name: 'builtin_ask_user',
				arguments: '{}',
				status: 'generated',
				parsedArgs: {
					questions: [{
						prompt: 'How would you like to run/play the Rust Tetris game?',
						options: [
							'Terminal game (crossterm) — runs in your terminal',
							'Desktop GUI (e.g. bevy/macroquad) — a windowed native app',
						],
					}],
				},
				questions: [{
					id: 'q1',
					prompt: 'How would you like to run/play the Rust Tetris game?',
					options: [
						'Terminal game (crossterm) — runs in your terminal',
						'Desktop GUI (e.g. bevy/macroquad) — a windowed native app',
					],
				}],
			}),
		});
		const ask = widget.root.querySelector('[data-testid="knox-gui-ask"]') as HTMLElement | null;
		assert.ok(ask);
		const submit = widget.root.querySelector('[data-testid="ask-user-submit"]') as HTMLButtonElement | null;
		assert.ok(submit?.disabled);
		const choice = Array.from(widget.root.querySelectorAll('.knox-gui-ask-choice-label')).find(el => el.textContent === 'Desktop GUI (e.g. bevy/macroquad)');
		assert.ok(choice);
		assert.ok(choice.parentElement?.querySelector('.knox-gui-ask-choice-desc')?.textContent?.includes('a windowed native app'));
		assert.ok(widget.root.querySelector('kbd.knox-gui-ask-kbd'));
		(choice.closest('button') as HTMLButtonElement).click();
		const enabled = widget.root.querySelector('[data-testid="ask-user-submit"]') as HTMLButtonElement | null;
		assert.strictEqual(enabled?.disabled, false);
		const askAfter = widget.root.querySelector('[data-testid="knox-gui-ask"]') as HTMLElement | null;
		askAfter?.dispatchEvent(new KeyboardEvent('keydown', { key: '1', bubbles: true }));
		assert.ok(widget.root.querySelector('.knox-gui-ask-choice.selected')?.textContent?.includes('Terminal game'));
		widget.askUserDrafts.set('ask', { q1: 'Red\u0001Blue', 'q1::freeform': 'Other' });
		store.patch({
			history: historyWithTool({
				id: 'ask',
				name: 'builtin_ask_user',
				arguments: '{}',
				status: 'done',
				questions: [{
					id: 'q1',
					prompt: 'How would you like to run/play the Rust Tetris game?',
					options: [
						'Terminal game (crossterm) — runs in your terminal',
						'Desktop GUI (e.g. bevy/macroquad) — a windowed native app',
					],
				}],
			}),
		});
		assert.ok(widget.root.querySelector('.knox-gui-ask-answer')?.textContent?.includes('Red, Blue, Other'));
	});

	test('ask_user recovers Cursor-style options and does not trap on empty args', async () => {
		const { widget, store } = await mount();
		store.patch({
			history: historyWithTool({
				id: 'ask-cursor',
				name: 'builtin_ask_user',
				arguments: JSON.stringify({
					title: 'Which syscall to add?',
					questions: [{
						id: 'syscall',
						options: [
							{ id: 'enosys', label: 'Implement an ENOSYS stub' },
							{ id: 'custom', label: 'Add a KnoxOS-specific syscall' },
						],
					}],
				}),
				status: 'generated',
				parsedArgs: {
					title: 'Which syscall to add?',
					questions: [{
						id: 'syscall',
						options: [
							{ id: 'enosys', label: 'Implement an ENOSYS stub' },
							{ id: 'custom', label: 'Add a KnoxOS-specific syscall' },
						],
					}],
				},
			}),
		});
		assert.ok(!widget.root.querySelector('[data-testid="knox-gui-ask-invalid"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-ask"]'));
		assert.ok(Array.from(widget.root.querySelectorAll('.knox-gui-ask-choice-label')).some(el => el.textContent === 'Implement an ENOSYS stub'));
		assert.ok(widget.root.querySelector('[data-testid="ask-user-deny"]'));
		assert.ok(widget.root.querySelector('[data-testid="ask-user-submit"]'));

		store.patch({
			history: historyWithTool({
				id: 'ask-empty',
				name: 'builtin_ask_user',
				arguments: '{}',
				status: 'generated',
				parsedArgs: {},
			}),
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-ask-invalid"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-ask"]'));
		assert.ok(widget.root.querySelector('[data-testid="ask-user-deny"]'));
		assert.ok(widget.root.querySelector('[data-testid="ask-user-submit"]'));
	});

	test('tool titles match original Knox + status + catalog template', async () => {
		const { widget, store } = await mount();
		store.patch({
			tools: [{
				name: 'builtin_view_subdirectory',
				group: 'Built-In',
				displayTitle: 'View Subdirectory',
				wouldLikeTo: 'View directory structure for "{{{ directory_path }}}"',
				isCurrently: 'Getting directory structure for "{{{ directory_path }}}"',
				hasAlready: 'Viewed directory structure for "{{{ directory_path }}}"',
			}],
			history: historyWithTool({
				id: 'dir',
				name: 'ls',
				arguments: '{"directory_path":"src"}',
				status: 'canceled',
				parsedArgs: { directory_path: 'src' },
			}),
		});
		const title = widget.root.querySelector('.knox-gui-tool-status-text')?.textContent ?? '';
		assert.ok(title.includes('Knox'), title);
		assert.ok(title.includes('Canceled'), title);
		assert.ok(title.includes('View directory structure for "src"'), title);
		assert.ok(!title.includes('Agent Tool Usage'), title);

		store.patch({
			history: historyWithTool({
				id: 'empty',
				name: '',
				arguments: '{',
				status: 'errored',
				parsedArgs: {},
				output: 'Tool call "" failed',
			}),
		});
		assert.ok(widget.root.querySelector('.knox-gui-tool-status-text')?.textContent?.includes('Agent Tool Usage'));
	});

	test('KN-374 composer @ mentions, / slash, image drop, history, and code-to-edit chips', async () => {
		const { widget, store } = await mount();
		const controller = widget.controller;

		await controller.loadMentions('');
		await timeout(0);
		assert.strictEqual(widget.root.querySelector('[data-suggestion-kind="mention"]')?.getAttribute('data-testid'), 'knox-gui-suggest');
		for (const title of DEFAULT_MENTION_PROVIDER_TITLES) {
			assert.ok(widget.root.querySelector(`[data-mention-id="${title}"]`), title);
		}
		(widget.root.querySelector('[data-mention-id="problems"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-mention-chip"]')?.textContent?.includes('Problems'));

		await controller.loadSlash('');
		await timeout(0);
		assert.strictEqual(widget.root.querySelector('[data-suggestion-kind="slash"]')?.getAttribute('data-testid'), 'knox-gui-suggest');
		for (const cmd of SLASH_BUILTINS) {
			assert.ok(widget.root.querySelector(`[data-mention-id="/${cmd.name}"]`), cmd.name);
		}
		(widget.root.querySelector('[data-mention-id="/commit"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-slash-chip"]')?.textContent?.includes('/commit'));

		store.patch({
			imagesSupported: true,
			images: [{ name: 'shot.png', imageUrl: 'data:image/png;base64,QQ==' }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-image-thumbs"]'));
		widget.showDropOverlay();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-drop-overlay"]'));
		widget.hideDropOverlay();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-drop-overlay"]'), null);

		controller.mentionDroppedFile('/workspace/src/app.ts');
		assert.ok(store.state.input.includes('@app.ts'));

		store.patch({
			mode: 'agent',
			codeToEdit: [{ filepath: 'file:///src/a.ts', range: { start: { line: 0 }, end: { line: 3 } } }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-code-to-edit-chip"]')?.textContent?.includes('a.ts'));
		store.patch({
			mode: 'edit',
			history: [],
			codeToEdit: [{ filepath: 'file:///src/a.ts', contents: 'const x = 1;', range: { start: { line: 0 }, end: { line: 3 } } }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-code-to-edit"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-code-to-edit-item"]')?.textContent?.includes('a.ts'));

		store.patch({ mode: 'agent' });
		widget.chatInputHistory = composerInputHistoryAdd(createComposerInputHistory(), inputDocFromPlainText('first'));
		widget.chatInputHistory = composerInputHistoryAdd(widget.chatInputHistory, inputDocFromPlainText('second'));
		store.setInputDoc(inputDocFromPlainText('draft'));
		widget.stepInputHistory(-1);
		assert.strictEqual(store.state.input, 'second');
		widget.stepInputHistory(-1);
		assert.strictEqual(store.state.input, 'first');
		widget.stepInputHistory(1);
		assert.strictEqual(store.state.input, 'second');
	});

	test('K-07 / K-12 checkpoint details modal: tabs, snapshot tree and viewer, getPreviousCheckpoint fallback', async () => {
		const sent: string[] = [];
		const snapshot = (content: string) => ({ relativePath: 'src/a.ts', content, encoding: 'utf8', size: content.length, lastModified: '2026-09-26T00:00:00.000Z' });
		const { widget, store } = await mount(message => {
			sent.push(message.messageType);
			switch (message.messageType) {
				case 'getCheckpointDetails':
					return { success: true, details: { id: 'cp-2', description: '{"step":2}', created: '2026-09-26T01:00:00.000Z', workspacePath: '/ws', conversationContext: { role: 'user', messageContent: 'refactor a', index: 0, timestamp: '2026-09-26T01:00:00.000Z' }, fileSnapshots: [snapshot('const a = 2;')] } };
				case 'computeCheckpointDiff':
					return { success: false, diff: null };
				case 'getPreviousCheckpoint':
					return { success: true, details: { id: 'cp-1', description: 'first', created: '2026-09-26T00:00:00.000Z', fileSnapshots: [snapshot('const a = 1;')] } };
				default:
					return undefined;
			}
		});
		const node = (id: string, created: string): IKnoxGuiCheckpointNode => ({
			id, description: id, created, kind: 'manual', tags: [], shortId: id.replace('-', ''), pinned: false, changedPaths: [], parents: [], fileChanges: { added: 0, modified: 0, deleted: 0 },
		});
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 2 },
			checkpoints: [node('cp-2', '2026-09-26T01:00:00.000Z'), node('cp-1', '2026-09-26T00:00:00.000Z')],
			checkpointView: 'checkpoints',
		});
		(widget.root.querySelector('[data-testid="checkpoint-row-cp2"] .knox-gui-checkpoint-details') as HTMLButtonElement).click();
		for (let i = 0; i < 5 && !widget.checkpointDetails?.diff; i++) {
			await timeout(5);
		}
		const modal = widget.root.querySelector('[data-testid="knox-gui-checkpoint-details"]');
		assert.ok(modal);
		assert.strictEqual(modal.querySelector('[data-testid="checkpoint-details-tab-files"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(modal.querySelector('.knox-gui-checkpoint-tree-row.selected')?.textContent?.includes('a.ts'));
		assert.ok(modal.querySelector('[data-testid="checkpoint-code-viewer"]')?.textContent?.includes('const a = 2;'));
		assert.ok(modal.querySelector('[data-testid="checkpoint-tree-splitter"]'));

		(modal.querySelector('[data-testid="checkpoint-details-tab-basic"]') as HTMLButtonElement).click();
		const basic = widget.root.querySelector('[data-testid="checkpoint-details-basic"]');
		assert.ok(basic?.textContent?.includes('/ws'));
		assert.ok(basic?.textContent?.includes('refactor a'));
		assert.ok(basic?.querySelector('pre.knox-gui-checkpoint-json')?.textContent?.includes('"step": 2'));

		assert.ok(sent.includes('getPreviousCheckpoint'));
		(widget.root.querySelector('[data-testid="checkpoint-details-tab-diff"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-compare-target"]'));
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-diff-viewer"]')?.textContent?.includes('const a = 1;'));

		(widget.root.querySelector('[data-testid="knox-gui-checkpoint-details"] .knox-gui-checkpoint-details-close') as HTMLButtonElement).click();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-checkpoint-details"]'), null);
	});

	test('K-01 / K-04 / K-05 / K-09 checkpoint shell, list states, chronological compare, restore errors', async () => {
		const { widget, store } = await mount(message => message.messageType === 'previewRestore' ? { success: false, message: 'Workspace is missing' } : undefined);
		const node = (id: string, created: string): IKnoxGuiCheckpointNode => ({
			id, description: id, created, kind: 'manual', tags: [], shortId: id.replace('-', ''), pinned: false, changedPaths: [], parents: [], fileChanges: { added: 0, modified: 0, deleted: 0 },
		});
		store.navigate('/checkpoint-graph');
		store.patch({ checkpointShell: { state: 'failed', checkpointCount: 0 }, checkpointView: 'graph' });
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-shell-action"]'));

		store.patch({ checkpointView: 'checkpoints', checkpointActiveWorkspace: '/ws/proj' });
		const empty = widget.root.querySelector('[data-testid="checkpoint-list-empty"]');
		assert.ok(empty?.textContent?.includes('proj'));
		assert.ok(empty?.querySelector('kbd'));

		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 2 },
			checkpoints: [node('cp-2', '2026-09-26T01:00:00.000Z'), node('cp-1', '2026-09-26T00:00:00.000Z')],
			checkpointCompareCatalog: [{ id: 'cp-2', description: 'second', created: '2026-09-26T01:00:00.000Z' }, { id: 'cp-1', description: 'first', created: '2026-09-26T00:00:00.000Z' }],
		});
		widget.root.querySelector('[data-testid="checkpoint-row-cp2"]')!.dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
		assert.strictEqual(widget.checkpointListSelectMode, true);
		assert.ok(widget.checkpointListSelected.has('cp-2'));
		widget.checkpointListSelected = new Set(['cp-2', 'cp-1']);
		widget.render();
		const compare = [...widget.root.querySelectorAll<HTMLButtonElement>('.knox-gui-checkpoint-list-actions button')].find(button => button.textContent?.trim() === 'Compare');
		compare!.click();
		assert.strictEqual(store.state.checkpointCompareLeftId, 'cp-1');
		assert.strictEqual(store.state.checkpointCompareRightId, 'cp-2');
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-compare-dialog"]')?.textContent?.includes('first'));
		store.patch({
			checkpointView: 'analysis',
			checkpointAnalysisCatalog: [{ id: 'cp-1', description: 'first' }],
			checkpointAnalysisId: 'cp-1',
			checkpointAnalysisPending: false,
			checkpointAnalysis: undefined,
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-analysis-unavailable"]')?.textContent, 'No analysis for this checkpoint.');
		store.patch({
			checkpointAnalysis: {
				checkpointId: 'cp-1', generatedDescription: 'd',
				riskAssessment: { level: 'Low', score: 1, factors: [], recommendations: [] },
				impactAnalysis: { affectedFeatures: [], affectedLayers: [], scope: 'Isolated' },
			},
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-risk-badge"]')?.textContent, 'Low(1.0)');
		store.patch({ checkpointView: 'checkpoints' });
		widget.onEscape(new KeyboardEvent('keydown', { key: 'Escape' }), store.state);
		assert.strictEqual(store.state.checkpointDialog, null);

		widget.checkpointListSelected = new Set(['cp-1']);
		widget.checkpointListDeleteConfirm = true;
		widget.render();
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-list-delete"]')?.textContent?.includes('delete 1 checkpoint?'));
		(widget.root.querySelector('[data-testid="checkpoint-list-delete"]')!.parentElement as HTMLElement).dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
		assert.strictEqual(widget.checkpointListDeleteConfirm, false);

		await widget.controller.openRestorePreview('cp-1');
		assert.strictEqual(widget.root.querySelector('[data-testid="restore-preview-error"]')?.textContent, 'Workspace is missing');
		(widget.root.querySelector('[data-testid="restore-preview-dialog"]')!.parentElement as HTMLElement).dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
		assert.strictEqual(store.state.checkpointDialog, null);
	});

	test('Restore preview lists extras unchecked and keeps a failed restore banner', async () => {
		const { widget, store } = await mount();
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 1 },
			checkpointDialog: 'restore',
			checkpointRestoreId: 'cp-1',
			checkpointRestorePreview: {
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
			checkpointRestoreSelected: ['a.ts'],
			checkpointRestoreDeleteExtras: false,
			checkpointRestoreError: 'restoreFailed',
		});
		const dialog = widget.root.querySelector('[data-testid="restore-preview-dialog"]');
		assert.ok(dialog?.textContent?.includes('a.ts'));
		assert.strictEqual(widget.root.querySelector('[data-testid="restore-preview-error"]')?.textContent, 'Could not restore this checkpoint.');
		const extra = widget.root.querySelector('[data-testid="restore-preview-extra"][data-path="extra.ts"] input') as HTMLInputElement | null;
		assert.ok(extra);
		assert.strictEqual(extra.checked, false);
		const deleteExtras = widget.root.querySelector('[data-testid="restore-preview-delete-extras"]') as HTMLInputElement | null;
		assert.ok(deleteExtras);
		assert.strictEqual(deleteExtras.checked, false);
		const restoreAll = [...widget.root.querySelectorAll<HTMLButtonElement>('.knox-gui-cpl-dialog-footer button')].find(button => button.textContent?.trim() === 'Restore all');
		assert.ok(restoreAll);
		assert.strictEqual(restoreAll.disabled, false);
	});

	test('I-11 / I-13 composer chips carry icons and dismiss, and the caret maps to doc positions', async () => {
		const { widget, store } = await mount();
		store.setInputDoc([{
			type: 'paragraph', content: [
				{ type: 'text', text: 'see ' },
				{ type: 'mention', id: 'file:///ws/a.ts', label: 'a.ts', itemType: 'file', query: 'file:///ws/a.ts' },
				{ type: 'text', text: ' @ap' },
			]
		}, { type: 'paragraph', content: [{ type: 'slash', id: '/commit', label: '/commit' }] }]);
		const editor = widget.root.querySelector('[data-testid="knox-gui-input"]') as HTMLElement;
		const chip = editor.querySelector('[data-testid="knox-gui-mention-chip"]') as HTMLElement;
		assert.ok(chip.classList.contains('is-openable'));
		assert.ok(chip.querySelector('[data-testid="mention-chip-file-icon"]'));
		assert.ok(chip.querySelector('[data-testid="mention-chip-file-icon"] .knox-gui-file-icon'));
		assert.ok(editor.querySelector('[data-testid="slash-command-chip-icon"]'));

		const text = chip.nextSibling as Text;
		const selection = document.getSelection()!;
		const range = document.createRange();
		range.setStart(text, 3);
		range.collapse(true);
		selection.removeAllRanges();
		selection.addRange(range);
		assert.deepStrictEqual(widget.caretDocPosition(editor), { block: 0, offset: 8 });
		widget.placeCaretAtDocPosition(editor, { block: 0, offset: 5 });
		assert.deepStrictEqual(widget.caretDocPosition(editor), { block: 0, offset: 5 });

		(chip.querySelector('[data-testid="mention-chip-dismiss"]') as HTMLButtonElement).click();
		assert.ok(!store.state.inputDoc.some(block => block.type === 'paragraph' && block.content.some(node => node.type === 'mention')));
		assert.ok(store.state.input.startsWith('see  @ap'));
	});

	test('KN-375 checkpoint overlay restore preview, word diffs, analysis, dashboard, and branches', async () => {
		const { widget, store } = await mount();
		const node: IKnoxGuiCheckpointNode = {
			id: 'cp-1',
			description: 'head',
			created: '2026-09-26T00:00:00.000Z',
			kind: 'manual',
			tags: ['wip'],
			shortId: 'cp1',
			pinned: false,
			changedPaths: ['a.ts'],
			parents: [],
			fileChanges: { added: 0, modified: 1, deleted: 0 },
		};
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 1 },
			checkpoints: [node],
			checkpointBranches: [{ id: 'main', name: 'main', headCheckpointId: 'cp-1', isActive: true, color: '#61afef' }],
			checkpointHeadId: 'cp-1',
			checkpointView: 'graph',
		});
		const tabs = widget.root.querySelector('[data-testid="checkpoint-panel-tabs"]');
		assert.ok(tabs);
		assert.strictEqual(tabs.getAttribute('role'), 'tablist');
		assert.ok(tabs.querySelector('[role="tab"][aria-selected="true"]'));
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-branch"]')?.textContent?.includes('main'));

		store.patch({
			checkpointDialog: 'restore',
			checkpointRestoreId: 'cp-1',
			checkpointRestorePreview: {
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
			checkpointRestoreSelected: ['a.ts'],
			checkpointRestoreShowDiff: true,
			checkpointRestoreDiff: {
				oldCheckpoint: { id: 'workspace', description: '', created: '' },
				newCheckpoint: { id: 'cp-1', description: 'head', created: '2026-09-26T00:00:00.000Z' },
				files: [{
					relativePath: 'a.ts',
					status: 'modified',
					oldContent: 'const foo = 1',
					newContent: 'const bar = 1',
					isBinary: false,
					additions: 1,
					deletions: 1,
				}],
			},
			checkpointDiffSelectedFile: 'a.ts',
		});
		assert.ok(widget.root.querySelector('[data-testid="restore-preview-dialog"]'));
		assert.ok(widget.root.querySelector('[data-testid="restore-preview-dialog"]')?.textContent?.includes('a.ts'));
		const restoreTitleIcon = widget.root.querySelector('.knox-gui-cpl-dialog-title .knox-gui-svg') as SVGElement | null;
		assert.ok(restoreTitleIcon);
		assert.strictEqual(restoreTitleIcon.getAttribute('aria-hidden'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-diff-viewer"]')?.classList.contains('knox-gui-diff-viewer') || widget.root.querySelector('.pierre-diff-container'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-diff-word-alt"]'));

		store.patch({
			checkpointDialog: null,
			checkpointView: 'dashboard',
			checkpointDashboardTab: 'overview',
			checkpointDashboard: {
				currentStorage: { totalBytes: 2048, checkpointCount: 1 },
				storageHistory: [],
				creationFrequency: [{ bucket: '2026-09-26', count: 2 }],
				restorationEvents: [],
				aiSessionMetrics: [{ sessionId: 's1', startedAt: '2026-09-26T00:00:00.000Z', filesChanged: 1, checkpointsCreated: 1, durationSeconds: 12 }],
				summary: {
					totalCheckpointsCreated: 4,
					totalRestorations: 1,
					restorationSuccessRate: 100,
					avgCreationTimeMs: 12,
					totalAiSessions: 1,
					avgChangesPerSession: 1,
					totalRollbacks: 0,
				},
			},
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-dashboard"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-dashboard"]')?.textContent?.includes('4'));

		store.patch({
			checkpointView: 'analysis',
			selectedCheckpointId: 'cp-1',
			checkpointAnalysisId: 'cp-1',
			checkpointAnalysis: {
				checkpointId: 'cp-1',
				generatedDescription: 'touched auth',
				riskAssessment: { level: 'Medium', score: 4, factors: [{ category: 'auth', description: 'login', weight: 1, affectedFiles: ['a.ts'] }], recommendations: ['review'] },
				impactAnalysis: { affectedFeatures: [{ name: 'login', impactLevel: 'Medium', changedFiles: ['a.ts'] }], affectedLayers: ['src'], scope: 'Module', linesAdded: 1, linesDeleted: 1 },
				counts: { changed: 1 },
			},
			checkpointAnalysisGroups: [
				{ groupName: 'session s1', kind: 'session', rationale: 'same session', confidence: 0.9, checkpointIds: ['cp-1'] },
				{ groupName: 'burst 2', kind: 'time', rationale: 'nearby', confidence: 0.7, checkpointIds: ['cp-1'] },
			],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis"]')?.textContent?.includes('touched auth'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-group"]')?.textContent?.includes('session s1'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-card"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-group-detail"]'), null);

		const groupToggles = () => [...widget.root.querySelectorAll<HTMLButtonElement>('[data-testid="knox-gui-checkpoint-analysis-group-toggle"]')];
		assert.strictEqual(groupToggles()[0].getAttribute('aria-expanded'), 'false');
		groupToggles()[0].click();
		assert.strictEqual(widget.checkpointAnalysisExpandedGroup, 'session::session s1::cp-1');
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-card"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-group-detail"]')?.textContent?.includes('touched auth'));
		assert.deepStrictEqual(groupToggles().map(button => button.getAttribute('aria-expanded')), ['true', 'false']);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-group"]')?.classList.contains('is-expanded'));

		groupToggles()[1].click();
		assert.strictEqual(widget.checkpointAnalysisExpandedGroup, 'time::burst 2::cp-1');
		assert.deepStrictEqual(groupToggles().map(button => button.getAttribute('aria-expanded')), ['false', 'true']);
		assert.ok(groupToggles()[1].closest('[data-testid="knox-gui-checkpoint-analysis-group"]')?.querySelector('[data-testid="knox-gui-checkpoint-analysis-group-detail"]')?.textContent?.includes('touched auth'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-card"]'), null);

		groupToggles()[1].click();
		assert.strictEqual(widget.checkpointAnalysisExpandedGroup, null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-card"]')?.textContent?.includes('touched auth'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-checkpoint-analysis-group-detail"]'), null);
		assert.deepStrictEqual(groupToggles().map(button => button.getAttribute('aria-expanded')), ['false', 'false']);
	});

	test('M-01 / M-02 / M-03 memory refresh, overview loading, browser selection and banners', async () => {
		const sent: string[] = [];
		const { widget, store } = await mount(message => {
			sent.push(message.messageType);
			if (message.messageType === 'brain/deleteMemories') {
				return { deleted: 1, failed: 1 };
			}
			if (message.messageType === 'brain/pinMemory') {
				return { success: false };
			}
			return undefined;
		});
		store.navigate('/memory');
		await timeout(0);
		store.patch({ memoryTab: 'overview', memoryOverviewLoading: true });
		assert.ok(widget.root.querySelector('[data-testid="memory-overview-loading"]'));

		// Distinct, descending timestamps keep the "recent" sort order deterministic (1, 2, 3); `new Date()` ties flaked on CI.
		const item = (id: string) => ({ id, title: `m${id}`, content: `content ${id}`, category: 'fact', createdAt: new Date(Date.UTC(2026, 8, 1, 0, 0, 10 - Number(id))).toISOString() });
		store.patch({ memoryOverviewLoading: false, memoryTab: 'memories', memories: [item('1'), item('2'), item('3')], memoryFilterTier: 'hot' });
		sent.length = 0;
		widget.memorySelectionMode = true;
		widget.controller.refreshMemoryActiveTab();
		assert.ok(!sent.includes('brain/searchMemories'));

		const tierSelect = widget.root.querySelector<HTMLSelectElement>('[data-testid="memory-filter-tier"]')!;
		assert.strictEqual(tierSelect.selectedOptions[0].textContent, 'Hot');
		store.patch({ memoryFilterTier: 'all' });
		widget.root.querySelector('[data-testid="memory-row-1"]')!.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		widget.root.querySelector('[data-testid="memory-row-3"]')!.dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
		assert.deepStrictEqual([...widget.memorySelectedIds].sort(), ['1', '2', '3']);
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-select-all-header"] [role="checkbox"]')?.getAttribute('aria-checked'), 'true');
		widget.memorySelectedIds = new Set(['1']);
		widget.render();
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-select-all-header"] [role="checkbox"]')?.getAttribute('aria-checked'), 'mixed');
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
		assert.strictEqual(widget.memorySelectionMode, false);

		widget.memorySelectionMode = true;
		widget.memorySelectedIds = new Set(['1', '2']);
		widget.memoryConfirmDeleteIds = ['1', '2'];
		widget.memoryConfirmDeleteBulk = true;
		widget.render();
		(widget.root.querySelector('[data-testid="memory-confirm-delete"]') as HTMLButtonElement).click();
		for (let i = 0; i < 5 && widget.memoryConfirmDeleteIds; i++) {
			await timeout(0);
		}
		assert.deepStrictEqual(store.state.memories.map(memory => memory.id), ['3']);
		assert.strictEqual(widget.memorySelectionMode, false);
		assert.ok(widget.root.querySelector('[data-testid="memory-browser-error"]')?.textContent?.includes('1 memories could not be forgotten'));

		await widget.controller.pinMemories(['3'], true, false);
		assert.strictEqual(store.state.memories[0].pinned, undefined);
		assert.strictEqual(store.state.memoryBrowserError?.key, 'memoryPinFailed');
	});

	test('T2 memories tab create, edit, mismatch, and composer Remember', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			if (message.messageType === 'brain/store') {
				return { id: 42 };
			}
			if (message.messageType === 'brain/updateMemory' || message.messageType === 'brain/mismatchMemory') {
				return { success: true };
			}
			return {};
		});
		store.navigate('/memory');
		await timeout(0);
		store.patch({
			memoryTab: 'memories',
			memories: [{ id: '7', title: 'auth cookie', content: 'httpOnly cookie', category: 'fact', createdAt: new Date(Date.UTC(2026, 8, 1)).toISOString() }],
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-create"]'));
		(widget.root.querySelector('[data-testid="memory-create"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="memory-editor-dialog"]'));
		const title = widget.root.querySelector('[data-testid="memory-editor-title"]') as HTMLInputElement;
		const content = widget.root.querySelector('[data-testid="memory-editor-content"]') as HTMLTextAreaElement;
		const category = widget.root.querySelector('[data-testid="memory-editor-category"]') as HTMLSelectElement;
		const save = widget.root.querySelector('[data-testid="memory-editor-save"]') as HTMLButtonElement;
		assert.strictEqual(save.disabled, true);
		title.value = 'always use bun';
		title.dispatchEvent(new Event('input', { bubbles: true }));
		content.value = 'always use bun for package installs';
		content.dispatchEvent(new Event('input', { bubbles: true }));
		category.value = 'preference';
		category.dispatchEvent(new Event('change', { bubbles: true }));
		assert.strictEqual(save.disabled, false);
		save.click();
		for (let i = 0; i < 8 && widget.memoryForm; i++) {
			await timeout(0);
		}
		assert.strictEqual(widget.memoryForm, null);
		assert.ok(posted.some(entry => entry.type === 'brain/store' && (entry.data as { title?: string }).title === 'always use bun' && (entry.data as { category?: string }).category === 'preference'));
		assert.ok(store.state.memories.some(memory => memory.id === '42' && memory.category === 'preference'));
		assert.ok(!posted.some(entry => entry.type === 'tools/call'));
		assert.strictEqual(store.state.memoryBrowserNotice?.key, 'memoryCreated');

		(widget.root.querySelector('[data-testid="memory-edit-7"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="memory-editor-dialog"]'));
		const editTitle = widget.root.querySelector('[data-testid="memory-editor-title"]') as HTMLInputElement;
		const editContent = widget.root.querySelector('[data-testid="memory-editor-content"]') as HTMLTextAreaElement;
		assert.strictEqual(editTitle.value, 'auth cookie');
		editTitle.value = 'auth cookie httpOnly';
		editTitle.dispatchEvent(new Event('input', { bubbles: true }));
		editContent.value = 'use httpOnly cookies';
		editContent.dispatchEvent(new Event('input', { bubbles: true }));
		(widget.root.querySelector('[data-testid="memory-editor-save"]') as HTMLButtonElement).click();
		for (let i = 0; i < 8 && widget.memoryForm; i++) {
			await timeout(0);
		}
		assert.ok(posted.some(entry => entry.type === 'brain/updateMemory' && (entry.data as { id?: number }).id === 7));
		assert.strictEqual(store.state.memories.find(memory => memory.id === '7')?.title, 'auth cookie httpOnly');

		await widget.controller.mismatchMemory('7');
		assert.ok(posted.some(entry => entry.type === 'brain/mismatchMemory' && (entry.data as { id?: number }).id === 7));
		assert.strictEqual(store.state.memoryBrowserNotice?.key, 'memoryMismatched');

		store.navigate('/');
		await timeout(0);
		store.patch({ inputDoc: inputDocFromPlainText('never commit secrets') });
		(widget.root.querySelector('[data-testid="knox-gui-remember"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="composer-remember-dialog"]'));
		const rememberContent = widget.root.querySelector('[data-testid="memory-editor-content"]') as HTMLTextAreaElement;
		assert.ok(rememberContent.value.includes('never commit secrets'));
		posted.length = 0;
		(widget.root.querySelector('[data-testid="memory-editor-save"]') as HTMLButtonElement).click();
		for (let i = 0; i < 8 && widget.memoryForm; i++) {
			await timeout(0);
		}
		assert.ok(posted.some(entry => entry.type === 'brain/store' && (entry.data as { content?: string })?.content?.includes('never commit secrets')));
		assert.ok(!posted.some(entry => entry.type === 'tools/call'));
	});

	test('K-17 graph: reveal open details and find hit, hover cleared on scroll, Cmd+H only scrolls, menu flip, prompt form', async () => {
		const sent: { type: string; data: unknown }[] = [];
		const { widget, store } = await mount(message => {
			sent.push({ type: message.messageType, data: message.data });
			return undefined;
		});
		const nodes: IKnoxGuiCheckpointNode[] = Array.from({ length: 40 }, (_, index) => ({
			id: `cp-${index}`,
			description: index === 35 ? 'needle checkpoint' : `checkpoint ${index}`,
			created: new Date(Date.UTC(2026, 8, 1, 0, 40 - index)).toISOString(),
			kind: 'manual',
			tags: [],
			shortId: `c${index}`,
			pinned: false,
			changedPaths: [],
			parents: index < 39 ? [`cp-${index + 1}`] : [],
			fileChanges: { added: 0, modified: 0, deleted: 0 },
		}));
		store.navigate('/checkpoint-graph');
		await new Promise(resolve => setTimeout(resolve, 0));
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: nodes.length },
			checkpoints: nodes,
			checkpointHeadId: 'cp-0',
			checkpointBranches: [{ id: 'main', name: 'main', headCheckpointId: 'cp-0', isActive: true }],
			checkpointView: 'graph',
		});
		const row = 28;
		widget.checkpointGraphViewport = 200;
		widget.checkpointGraphScrollTop = 0;
		widget.checkpointGraphOpenId = 'cp-20';
		widget.render();
		assert.strictEqual(widget.checkpointGraphScrollTop, 20 * row + row + 240 - 200, 'inline details scroll into view');

		widget.checkpointGraphOpenId = null;
		widget.checkpointGraphScrollTop = 0;
		widget.checkpointGraphFindOpen = true;
		widget.checkpointGraphFindQuery = 'needle';
		widget.render();
		assert.strictEqual(widget.checkpointGraphScrollTop, 35 * row, 'find hit scrolls into view');

		widget.checkpointGraphFindOpen = false;
		widget.checkpointGraphFindQuery = '';
		widget.checkpointGraphScrollTop = 0;
		widget.render();
		widget.root.querySelector('[data-testid="checkpoint-graph-vertex"]')!.dispatchEvent(new MouseEvent('mouseenter', { clientX: 10, clientY: 10 }));
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-hover"]'));
		widget.root.querySelector('.knox-gui-graph-scroll')!.dispatchEvent(new Event('scroll'));
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-graph-hover"]'), null, 'scroll clears the hover tip');

		assert.ok(onCheckpointGraphKeyDown(widget, new KeyboardEvent('keydown', { key: 'h', metaKey: true }), store.state));
		await new Promise(resolve => setTimeout(resolve, 0));
		assert.strictEqual(widget.checkpointGraphOpenId, null, 'Cmd+H scrolls to HEAD without opening it');
		assert.strictEqual(widget.checkpointGraphPendingHead, false);

		const win = window;
		widget.checkpointGraphMenu = { kind: 'row', nodeId: 'cp-3', x: win.innerWidth - 4, y: win.innerHeight - 4 };
		widget.render();
		await Promise.resolve();
		const menu = widget.root.querySelector('[data-testid="checkpoint-graph-menu"]') as HTMLElement;
		assert.ok(parseFloat(menu.style.left) < win.innerWidth - 4 && parseFloat(menu.style.top) < win.innerHeight - 4, 'menu flips inside the window');
		widget.root.querySelector('.knox-gui-graph-menu-backdrop')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
		assert.strictEqual(widget.checkpointGraphMenu, null, 'right-click on the backdrop closes the menu');

		widget.checkpointGraphMenu = { kind: 'row', nodeId: 'cp-3', x: 10, y: 10 };
		widget.render();
		([...widget.root.querySelectorAll('.knox-gui-graph-menu-item')].find(item => item.textContent?.includes('Create branch')) as HTMLButtonElement).click();
		await Promise.resolve();
		const input = widget.root.querySelector('#knox-checkpoint-graph-prompt-input') as HTMLInputElement;
		assert.ok(widget.root.querySelector('form.knox-gui-graph-prompt'));
		assert.strictEqual(document.activeElement, input, 'prompt input is focused');
		input.value = 'feature';
		input.dispatchEvent(new Event('input'));
		input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
		assert.strictEqual(widget.checkpointGraphPrompt, null);
		assert.ok(sent.some(message => message.type === 'createCheckpointBranch' && (message.data as { name: string }).name === 'feature'));
	});

	test('graph merge conflict reloads so Continue/Abort is reachable', async () => {
		const node = (id: string): IKnoxGuiCheckpointNode => ({
			id, description: id, created: '2026-09-26T00:00:00.000Z', kind: 'manual', tags: [], shortId: id, pinned: false, changedPaths: [], parents: [], fileChanges: { added: 0, modified: 0, deleted: 0 },
		});
		const { widget, store } = await mount(message => {
			if (message.messageType === 'getCheckpointGraphUiState') {
				return { mute: true, detailsLocation: 'dock' };
			}
			if (message.messageType === 'mergeCheckpointBranches') {
				return { success: false, conflicts: [{ path: 'a.ts' }], mergeInProgress: true };
			}
			if (message.messageType === 'getCheckpointGraphShell') {
				return { state: 'ready', checkpointCount: 2, workspaceFolders: [], activeWorkspacePath: '/tmp' };
			}
			if (message.messageType === 'checkpointGraph') {
				return {
					nodes: [node('cp-1')],
					branches: [{ id: 'main', name: 'main', headCheckpointId: 'cp-1', isActive: true }],
					headCheckpointId: 'cp-1',
					mergeInProgress: { operation: 'merge', sourceName: 'other', targetName: 'feature', conflictPaths: ['a.ts'] },
				};
			}
			if (message.messageType === 'checkpointWorkingTree') {
				return { paths: [] };
			}
			return { success: true };
		});
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 2 },
			checkpoints: [node('cp-1')],
			checkpointBranches: [
				{ id: 'main', name: 'main', headCheckpointId: 'cp-1', isActive: true },
				{ id: 'other', name: 'other', headCheckpointId: 'cp-1', isActive: false },
			],
			checkpointHeadId: 'cp-1',
			checkpointView: 'graph',
		});
		widget.checkpointGraphPrompt = { kind: 'merge', sourceId: 'other', targetId: 'main' };
		widget.render();
		(widget.root.querySelector('[data-testid="checkpoint-graph-dialog-confirm"]') as HTMLButtonElement).click();
		for (let i = 0; i < 20 && !widget.root.querySelector('[data-testid="checkpoint-graph-merge"]'); i++) {
			await timeout(0);
		}
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-merge"]'), 'merge banner appears after conflict');
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-merge-continue"]'));
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-graph-merge-abort"]'));
	});

	test('K-08 diff viewer: changed files only, summary header, aligned split rows, collapsed context, folder tree chips, binary previews, empty state', async () => {
		const { widget, store } = await mount();
		const oldLines = Array.from({ length: 20 }, (_, index) => `line ${index + 1}`);
		const newLines = oldLines.map((line, index) => index === 1 ? 'line two' : index === 17 ? 'line eighteen' : line);
		const file = (relativePath: string, status: IKnoxGuiCheckpointDiffFile['status'], extra: Partial<IKnoxGuiCheckpointDiffFile> = {}): IKnoxGuiCheckpointDiffFile => ({
			relativePath, status, oldContent: 'x', newContent: 'x', isBinary: false, additions: 0, deletions: 0, ...extra,
		});
		const diff = {
			oldCheckpoint: { id: 'a', description: 'before work', created: '' },
			newCheckpoint: { id: 'b', description: 'after work', created: '' },
			files: [
				file('src/long.ts', 'modified', { oldContent: oldLines.join('\n'), newContent: newLines.join('\n'), additions: 2, deletions: 2 }),
				file('src/same.ts', 'unchanged'),
				file('src/new.ts', 'added', { oldContent: null, newContent: 'fresh', additions: 1 }),
				file('logo.png', 'modified', { isBinary: true, oldEncoding: 'base64', newEncoding: 'base64', oldContent: 'AAAA', newContent: 'BBBB' }),
			],
		};
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 2 },
			checkpointView: 'graph',
			checkpointDialog: 'restore',
			checkpointRestoreId: 'b',
			checkpointRestorePreview: { checkpointId: 'b', description: 'after work', modified: 2, added: 1, deleted: 0, writePaths: [], extraPaths: [], skippedFiles: [], files: [{ relativePath: 'src/long.ts', action: 'overwrite', additions: 2, deletions: 2, hunkCount: 2 }] },
			checkpointRestoreSelected: [],
			checkpointRestoreShowDiff: true,
			checkpointRestoreDiff: diff,
			checkpointDiffSelectedFile: 'src/same.ts',
			checkpointDiffView: 'split',
		});
		const viewer = () => widget.root.querySelector('[data-testid="checkpoint-diff-viewer"]')!;
		assert.ok(viewer().textContent?.includes('before work') && viewer().textContent?.includes('after work'));
		const summary = viewer().querySelector('[data-testid="checkpoint-diff-summary"]')!;
		assert.ok(summary.textContent?.includes('3 files changed'));
		assert.ok(summary.textContent?.includes('+3') && summary.textContent?.includes('-2'));
		const tree = () => viewer().querySelector('[data-testid="checkpoint-diff-tree"]')!;
		assert.ok(!tree().textContent?.includes('same.ts'), 'unchanged files are dropped');
		assert.ok(tree().querySelector('.knox-gui-file-tree-row.selected')?.textContent?.includes('long.ts'), 'falls back to the first changed file');
		assert.ok([...tree().querySelectorAll('.knox-gui-file-tree-chip')].map(chip => chip.textContent).join(',').includes('BIN'));
		assert.ok([...tree().querySelectorAll('.knox-gui-file-tree-chip')].some(chip => chip.textContent === 'A'));

		const pairedRow = [...viewer().querySelectorAll('.knox-gui-diff-split-row')].find(row => row.textContent?.includes('line 2') && row.textContent?.includes('line two'));
		assert.ok(pairedRow, 'removed and added lines share one split row');
		const gaps = viewer().querySelectorAll('[data-testid="checkpoint-diff-gap"]');
		assert.strictEqual(gaps.length, 1);
		assert.ok(gaps[0].textContent?.includes('9 lines hidden'));
		const hasCode = (text: string) => [...viewer().querySelectorAll('.knox-gui-diff-code')].some(code => code.textContent === text);
		assert.ok(!hasCode('line 10'));
		(gaps[0] as HTMLButtonElement).click();
		assert.ok(hasCode('line 10'));

		const folder = [...tree().querySelectorAll('.knox-gui-file-tree-row.is-folder')].find(row => row.textContent?.includes('src')) as HTMLElement;
		folder.click();
		assert.ok(!tree().textContent?.includes('long.ts'), 'folder collapses');
		(tree().querySelector('.knox-gui-file-tree-row.is-folder') as HTMLElement).click();
		assert.ok(tree().textContent?.includes('long.ts'));

		([...tree().querySelectorAll('.knox-gui-file-tree-row')].find(row => row.textContent?.includes('logo.png')) as HTMLElement).click();
		const binary = viewer().querySelector('[data-testid="checkpoint-diff-binary"]')!;
		assert.strictEqual(binary.querySelectorAll('img.knox-gui-diff-binary-image').length, 2);
		assert.ok(binary.textContent?.includes('Previous Version') && binary.textContent?.includes('Current Version'));

		store.patch({ checkpointRestoreDiff: { ...diff, files: [file('src/same.ts', 'unchanged')] } });
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-diff-empty"]')?.textContent?.includes('No Changes Detected'));
	});

	test('K-11 timeline: header and branches, weekday groups, badges, compare indicator, branch and delete forms, keys, empty state', async () => {
		const sent: { type: string; data: unknown }[] = [];
		const { widget, store } = await mount(message => {
			sent.push({ type: message.messageType, data: message.data });
			return message.messageType === 'createCheckpointBranch' || message.messageType === 'switchCheckpointBranch' || message.messageType === 'deleteCheckpoints' ? { success: true } : undefined;
		});
		const node = (id: string, created: string, extra: Partial<IKnoxGuiCheckpointNode> = {}): IKnoxGuiCheckpointNode => ({
			id, description: `desc ${id}`, created, kind: 'manual', tags: [], shortId: id.slice(0, 7), pinned: false, changedPaths: [], parents: [], fileChanges: { added: 1, modified: 0, deleted: 0 }, ...extra,
		});
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 3 },
			checkpointView: 'timeline',
			checkpointTimeline: [
				node('cp-old-0001', '2026-09-24T10:00:00.000Z', { branchId: 'main' }),
				node('cp-new-0003', '2026-09-26T10:00:00.000Z', { kind: 'auto', branchId: 'main', tags: ['release'], isIncremental: true, deltaDepth: 2, timelineRisk: 'Medium', conversationContext: { role: 'user', messageContent: 'fix the bug' } }),
				node('cp-mid-0002', '2026-09-26T08:00:00.000Z', { kind: 'merge' }),
			],
			checkpointTimelineBranches: [{ id: 'main', name: 'main', headCheckpointId: 'cp-new-0003', isActive: true }, { id: 'exp', name: 'experiment', headCheckpointId: 'cp-old-0001', isActive: false }],
		});
		const q = (selector: string) => widget.root.querySelector(selector);
		assert.strictEqual(q('[data-testid="checkpoint-timeline-count"]')?.textContent, '3');
		assert.ok(q('[data-testid="checkpoint-timeline-branch-toggle"]')?.textContent?.includes('main'));
		assert.strictEqual(widget.root.querySelectorAll('[data-testid="checkpoint-timeline-date"]').length, 2);
		const cards = [...widget.root.querySelectorAll('[data-testid="checkpoint-timeline-card"]')];
		assert.ok(cards[0].textContent?.includes('desc cp-new-0003'), 'newest first');
		assert.ok(cards[0].classList.contains('current'));
		assert.strictEqual(cards[0].querySelector('[data-testid="checkpoint-timeline-delta"]')?.textContent, 'Δ2');
		assert.ok(cards[0].querySelector('[data-testid="checkpoint-timeline-risk"]'));
		assert.ok(cards[0].querySelector('[data-testid="checkpoint-timeline-branch-dot"]'));
		assert.ok(cards[0].textContent?.includes('release'));

		const chips = q('[data-testid="checkpoint-timeline-branches"]')!;
		[...chips.querySelectorAll('button')].find(button => button.textContent?.includes('experiment'))!.click();
		assert.ok(sent.some(message => message.type === 'switchCheckpointBranch' && (message.data as { branchId: string }).branchId === 'exp'));
		(q('[data-testid="checkpoint-timeline-branch-toggle"]') as HTMLButtonElement).click();
		assert.strictEqual(q('[data-testid="checkpoint-timeline-branches"]'), null);

		widget.checkpointTimelineExpanded.add('cp-new-0003');
		widget.render();
		assert.ok(q('.knox-gui-timeline-message')?.textContent?.includes('fix the bug'));
		(q('[data-testid="checkpoint-timeline-compare-button"]') as HTMLButtonElement).click();
		assert.ok(q('[data-testid="checkpoint-timeline-compare"]')?.textContent?.includes('cp-new-0'));
		assert.ok(q('.knox-gui-timeline-item.is-compare'));

		(q('[data-testid="checkpoint-timeline-branch-button"]') as HTMLButtonElement).click();
		const nameInput = q('#knox-checkpoint-branch-name') as HTMLInputElement;
		nameInput.value = 'hotfix';
		nameInput.dispatchEvent(new Event('input'));
		(q('[data-testid="checkpoint-timeline-branch-create"]') as HTMLButtonElement).click();
		assert.ok(sent.some(message => message.type === 'createCheckpointBranch' && (message.data as { name: string }).name === 'hotfix'));

		(q('[data-testid="checkpoint-timeline-delete"]') as HTMLButtonElement).click();
		assert.ok(q('[data-testid="checkpoint-timeline-delete-dialog"]'));
		assert.ok(!sent.some(message => message.type === 'deleteCheckpoints'), 'delete waits for confirmation');
		(q('[data-testid="checkpoint-timeline-delete-confirm"]') as HTMLButtonElement).click();
		assert.ok(sent.some(message => message.type === 'deleteCheckpoints'));

		widget.checkpointTimelineQuery = 'nothing-matches';
		widget.render();
		assert.ok(q('[data-testid="checkpoint-timeline-empty"]'));
		assert.ok(checkpointTimelineEscape(widget, store.state));
		assert.strictEqual(widget.checkpointTimelineQuery, '');
		assert.strictEqual(store.state.checkpointComparePickId, undefined, 'Escape cancels compare');
		window.dispatchEvent(new KeyboardEvent('keydown', { key: '/' }));
		assert.strictEqual(document.activeElement, q('#knox-checkpoint-timeline-search'));
	});

	test('K-14 performance dashboard: loading and no-data, stat cards, storage tab, full activity list, top-5 AI sessions', async () => {
		const { widget, store } = await mount();
		store.navigate('/checkpoint-graph');
		store.patch({ checkpointShell: { state: 'ready', checkpointCount: 1 }, checkpointView: 'dashboard', checkpointDashboardLoading: true });
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-dashboard-loading"]'));
		store.patch({ checkpointDashboardLoading: false, checkpointDashboard: undefined });
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-dashboard-nodata"]'));

		const session = (i: number) => ({ sessionId: `session-${i}-xyz`, startedAt: '2026-09-26T00:00:00.000Z', filesChanged: i, linesAdded: 3, linesDeleted: 1, checkpointsCreated: 1, rollbacks: i === 0 ? 2 : 0, durationSeconds: 90 });
		store.patch({
			checkpointDashboardTab: 'overview',
			checkpointDashboard: {
				currentStorage: { totalBytes: 1024 * 1024, checkpointCount: 3, blobCount: 7 },
				storageHistory: [{ timestamp: '2026-09-26T00:00:00.000Z', totalBytes: 1024, checkpointCount: 1 }],
				creationFrequency: [{ bucket: '2026-09-26', count: 2 }],
				restorationEvents: Array.from({ length: 15 }, (_, i) => ({ timestamp: '2026-09-26T00:00:00.000Z', checkpointId: `checkpoint-${i}`, success: i !== 0, durationMs: 1500, filesRestored: 2, filesFailed: 0 })),
				aiSessionMetrics: Array.from({ length: 7 }, (_, i) => session(i)),
				summary: { totalCheckpointsCreated: 4, totalRestorations: 15, restorationSuccessRate: 80, avgCreationTimeMs: 12.4, totalAiSessions: 7, avgChangesPerSession: 2, totalRollbacks: 2 },
			},
		});
		const root = () => widget.root.querySelector('[data-testid="knox-gui-checkpoint-dashboard"]')!;
		assert.strictEqual(root().querySelectorAll('.knox-gui-dash-card-icon').length, 4);
		assert.ok(root().textContent?.includes('12ms'));
		assert.ok(root().textContent?.includes('1 MB'));
		assert.ok(root().querySelector('.knox-gui-chart-grid'));
		assert.ok(root().querySelector('.odp-chip')?.textContent?.includes('14'), 'creation chart pads to 14 days');

		store.patch({ checkpointDashboardTab: 'storage' });
		assert.ok(root().textContent?.includes('7 blobs'));
		assert.ok(root().querySelector('.knox-gui-chart'));

		store.patch({ checkpointDashboardTab: 'activity' });
		assert.strictEqual(root().querySelectorAll('[data-testid="checkpoint-dashboard-restoration"]').length, 15);
		assert.ok(root().querySelector('[data-testid="checkpoint-dashboard-rate"]')?.classList.contains('is-yellow'));
		assert.ok(root().textContent?.includes('1.5s'));
		assert.strictEqual(root().querySelector('.knox-gui-chart'), null, 'activity tab has no creation chart');

		store.patch({ checkpointDashboardTab: 'ai' });
		assert.strictEqual(root().querySelectorAll('[data-testid="checkpoint-dashboard-session"]').length, 5);
		assert.ok(root().textContent?.includes('2.0'));
		assert.ok(root().querySelector('.knox-gui-dash-session-stats .is-orange'));
	});

	test('K-15 share panel: loading, header and tab counts, bundle card, missing file, expandable audit rows', async () => {
		const { widget, store } = await mount(message => message.messageType === 'getSharedCheckpointBundles' ? {
			success: true,
			bundles: [
				{ id: 'b1', description: 'Release', sharedAt: '2026-09-26T00:00:00.000Z', checkpointCount: 3, filePath: '/tmp/b1.knoxbundle', machineId: 'abcdef123456', exists: true },
				{ id: 'b2', description: '', sharedAt: '2026-09-25T00:00:00.000Z', checkpointCount: 1, filePath: '/tmp/b2.knoxbundle', machineId: 'unknown', exists: false },
			],
			auditRecords: [{ id: 'a1', timestamp: '2026-09-26T00:00:00.000Z', userId: 'u', machineId: 'm1', action: 'share', resourceType: 'bundle', resourceId: 'b1234567890', outcome: 'success', details: '{"n":3}' }],
		} : undefined);
		store.navigate('/checkpoint-graph');
		store.patch({ checkpointShell: { state: 'ready', checkpointCount: 1 }, checkpointView: 'share', checkpointShareLoading: true });
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-share-loading"]'));
		await widget.controller.loadShareBundles();
		store.patch({ checkpointShareLoading: false });
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-share-tab-shared"] .knox-gui-checkpoint-share-count')?.textContent, '2');
		const bundles = widget.root.querySelectorAll('[data-testid="checkpoint-share-bundle"]');
		assert.strictEqual(bundles.length, 2);
		assert.ok(bundles[0].textContent?.includes('abcdef12'));
		assert.ok(bundles[0].textContent?.includes('3 '));
		assert.ok(bundles[1].querySelector('[data-testid="checkpoint-share-missing"]'));
		assert.strictEqual(bundles[1].querySelectorAll('button').length, 0, 'missing bundles hide Import and Reveal');

		store.patch({ checkpointShareTab: 'audit' });
		assert.ok(widget.root.querySelector('.knox-gui-checkpoint-audit-root'));
		const row = widget.root.querySelector('[data-testid="checkpoint-audit-row"] button') as HTMLButtonElement;
		assert.ok(row.textContent?.includes('bundle/b1234567...'));
		assert.ok(row.textContent?.includes('OK'));
		assert.ok(row.querySelector('.knox-gui-checkpoint-audit-action.is-green'));
		assert.ok(row.querySelector('.knox-gui-checkpoint-audit-outcome.is-default'));
		assert.strictEqual(row.getAttribute('aria-expanded'), 'false');
		row.click();
		const detail = widget.root.querySelector('[data-testid="checkpoint-audit-detail"]');
		assert.ok(detail?.textContent?.includes('Machine'));
		assert.ok(detail?.textContent?.includes('bundle / b1234567890'));
		assert.ok(detail?.querySelector('pre')?.textContent?.includes('"n":3'));
		assert.ok(detail?.textContent?.includes('success'));
		assert.strictEqual((widget.root.querySelector('[data-testid="checkpoint-audit-row"] button') as HTMLButtonElement).getAttribute('aria-expanded'), 'true');
		(widget.root.querySelector('[data-testid="checkpoint-audit-row"] button') as HTMLButtonElement).click();
		assert.strictEqual(widget.root.querySelector('[data-testid="checkpoint-audit-detail"]'), null);

		store.patch({
			checkpointShareAudit: [
				{ id: 'a2', timestamp: '2026-09-26T00:00:00.000Z', userId: 'u', machineId: '', action: 'restore', resourceType: 'checkpoint', resourceId: 'cp1', outcome: 'failure', details: '{}' },
				{ id: 'a3', timestamp: '2026-09-26T00:00:00.000Z', userId: 'u', machineId: 'm', action: 'delete', resourceType: 'checkpoint', resourceId: 'cp2', outcome: 'partial', details: '{}' },
			],
		});
		store.patch({ checkpointShareTab: 'audit' });
		const rows = widget.root.querySelectorAll('[data-testid="checkpoint-audit-row"] button');
		assert.ok(rows[0].querySelector('.knox-gui-checkpoint-audit-action.is-orange'));
		assert.strictEqual(rows[0].querySelector('.knox-gui-checkpoint-audit-outcome.is-destructive')?.textContent, 'FAIL');
		assert.ok(rows[1].querySelector('.knox-gui-checkpoint-audit-action.is-red'));
		assert.strictEqual(rows[1].querySelector('.knox-gui-checkpoint-audit-outcome.is-secondary')?.textContent, 'PARTIAL');

		store.patch({ checkpointShareAudit: [] });
		assert.ok(widget.root.querySelector('[data-testid="checkpoint-audit-empty"]'));
		assert.ok(widget.root.querySelector('.knox-gui-checkpoint-audit-root .knox-gui-cp-empty'));
	});

	test('K-16 checkpoint config form: sections, help and inline errors, raw storage input, conditional rows, save flow', async () => {
		let saved: unknown;
		const { widget, store } = await mount(message => {
			if (message.messageType === 'saveCheckpointConfig') {
				saved = message.data;
				return { success: true };
			}
			return undefined;
		});
		store.navigate('/checkpoint-graph');
		const config = { ...DEFAULT_CHECKPOINT_CONFIG };
		store.patch({ checkpointShell: { state: 'ready', checkpointCount: 1 }, checkpointView: 'configuration', checkpointConfig: config, checkpointConfigDraft: { ...config } });
		const q = (selector: string) => widget.root.querySelector(selector);
		assert.strictEqual(q('[data-testid="checkpoint-config-sections"]')?.querySelectorAll('.knox-gui-config-card').length, 4);
		assert.strictEqual(q('[data-field="maxCheckpoints"] .knox-gui-checkpoint-config-help')?.textContent?.length !== 0, true);
		assert.strictEqual(q('[data-testid="checkpoint-config-unsaved"]'), null);
		assert.ok((q('[data-testid="checkpoint-config-save"]') as HTMLButtonElement).disabled);

		store.patch({ checkpointConfigDraft: { ...config, autoCleanup: false } });
		assert.strictEqual(q('[data-field="cleanupInterval"]'), null, 'cleanup interval only with auto-cleanup');
		assert.ok(q('[data-testid="checkpoint-config-unsaved"]'));
		store.patch({ checkpointConfigDraft: { ...config } });

		const storage = () => q('#maxStorage') as HTMLInputElement;
		storage().value = 'lots';
		storage().dispatchEvent(new Event('input'));
		assert.ok(q('[data-field="maxStorage"] [data-testid="checkpoint-config-error"]'));
		assert.ok(q('[data-testid="checkpoint-config-unsaved"]'), 'an unparseable storage input is a change');
		assert.ok((q('[data-testid="checkpoint-config-save"]') as HTMLButtonElement).disabled);
		storage().value = '2048mb';
		storage().dispatchEvent(new Event('input'));
		assert.strictEqual(store.state.checkpointConfigDraft?.maxStorageBytes, 2048 * 1024 * 1024);
		storage().dispatchEvent(new FocusEvent('blur'));
		assert.strictEqual(storage().value, '2.0 GB', 'normalized on blur');

		const maxCheckpoints = q('#maxCheckpoints') as HTMLInputElement;
		maxCheckpoints.value = '0';
		maxCheckpoints.dispatchEvent(new Event('input'));
		assert.ok(q('[data-field="maxCheckpoints"] [data-testid="checkpoint-config-error"]'));
		(q('#maxCheckpoints') as HTMLInputElement).value = '50';
		q('#maxCheckpoints')!.dispatchEvent(new Event('input'));

		(q('[data-testid="checkpoint-config-save"]') as HTMLButtonElement).click();
		for (let i = 0; i < 5 && store.state.checkpointConfigStatus?.type !== 'success'; i++) {
			await timeout(0);
		}
		assert.strictEqual((saved as { config: { maxCheckpoints: number } }).config.maxCheckpoints, 50);
		assert.ok(q('[data-testid="checkpoint-config-status"]')?.classList.contains('is-success'));
		assert.strictEqual(q('[data-testid="checkpoint-config-unsaved"]'), null);
	});

	test('M-04 / M-05 / M-06 graph and session states, settings validation, confirm, and result', async () => {
		const sent: { type: string; data: unknown }[] = [];
		const { widget, store } = await mount(message => {
			sent.push({ type: message.messageType, data: message.data });
			if (message.messageType === 'brain/updateConfig' || message.messageType === 'brain/heal') {
				return { ok: true };
			}
			return undefined;
		});
		store.navigate('/memory');
		await timeout(0);

		store.patch({
			memoryTab: 'sessions',
			memorySessions: [{ id: 's1', title: 'Ship', messageCount: 1 }, { id: 's2', title: 'Other', messageCount: 1 }],
			memorySessionQuery: 'ship',
			memorySelectedSessionId: 's1',
			memorySessionHistoryLoading: true,
			memorySessionError: 'memorySessionHistoryLoadError',
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-session-error"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-session-history-loading"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-session-count"]')?.textContent?.includes('1'));
		assert.ok(widget.root.querySelector('[data-testid="memory-session-use-context"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-session-delete"]'));

		const entity = (id: number, entityType: string) => ({ id, name: `E${id}`, entityType, mentionCount: 1 });
		store.patch({
			memoryTab: 'graph',
			memoryGraphStats: { totalEntities: 3, totalEdges: 2, entityTypes: { concept: 2, file: 1 }, maxEntities: 5000, maxDepth: 3 },
			memoryGraphEntities: [entity(1, 'concept')],
			memoryExplore: {
				centerId: 1,
				entities: [entity(1, 'concept'), entity(2, 'file')],
				edges: [{ id: 10, source: 1, target: 2, relationship: 'uses', weight: 1 }, { id: 11, source: 2, target: 9, relationship: 'calls', weight: 1 }],
				entityDepths: { 1: 0, 2: 1 },
			},
			memoryGraphLoading: true,
		});
		const typeOptions = [...widget.root.querySelectorAll<HTMLOptionElement>('[data-testid="memory-graph-type"] option')].map(option => option.textContent);
		assert.deepStrictEqual(typeOptions.slice(1), ['concept (2)', 'file (1)']);
		assert.strictEqual(widget.root.querySelectorAll('[data-testid="memory-explore-edge"]').length, 1);
		assert.ok(widget.root.querySelector('[data-testid="memory-graph-loading"]'));
		store.patch({ memoryGraphLoading: false, memoryGraphError: 'boom' });
		assert.ok(widget.root.querySelector('[data-testid="memory-graph-error"]')?.textContent?.includes('boom'));

		store.patch({ memoryTab: 'settings', memoryConfig: {}, memoryConfigLoading: true });
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-settings"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-settings-loading"]'));
		store.patch({ memoryConfigLoading: false, memoryConfig: { retrieval_top_k: 50, wm_inject_min_relevance: 0.35 } });
		assert.ok(widget.root.querySelector('[data-testid="memory-brain-enabled"]'));
		assert.ok(widget.root.querySelector('[data-setting="retrieval_top_k"]'));
		assert.strictEqual(widget.root.querySelector('[data-setting="wm_inject_min_relevance"]'), null, 'expert retrieval stays collapsed');
		(widget.root.querySelector('[data-testid="memory-expert-retrieval-toggle"]') as HTMLButtonElement).click();
		assert.strictEqual(widget.root.querySelector<HTMLInputElement>('[data-setting="wm_inject_min_relevance"] input')?.value, '35');
		assert.strictEqual(widget.root.querySelector('[data-setting="compression_ratio_hot"]'), null, 'compression ratios stay hidden leftover');
		assert.strictEqual(widget.root.querySelector('[data-setting="hot_to_warm_hours"]'), null, 'hot_to_warm_hours stays hidden leftover');
		assert.strictEqual(widget.root.querySelector('[data-setting="warm_to_cold_days"]'), null, 'warm_to_cold_days stays hidden leftover');
		assert.strictEqual(widget.root.querySelector('[data-setting="cold_prune_days"]'), null, 'cold_prune_days stays hidden leftover');
		const topK = () => widget.root.querySelector<HTMLInputElement>('[data-setting="retrieval_top_k"] input')!;
		sent.length = 0;
		topK().value = '2';
		topK().dispatchEvent(new FocusEvent('blur'));
		assert.strictEqual(topK().value, '50', 'out-of-range input reverts');
		assert.ok(!sent.some(message => message.type === 'brain/updateConfig'));
		topK().value = '30';
		topK().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
		assert.ok(sent.some(message => message.type === 'brain/updateConfig' && (message.data as { key?: string; value?: string }).value === '30'));
		await timeout(0);
		assert.ok(widget.root.querySelector('[data-setting="retrieval_top_k"] [data-testid="memory-setting-saved"]'));

		(widget.root.querySelector('[data-testid="knox-gui-memory-purge"]') as HTMLButtonElement).click();
		assert.ok(widget.root.querySelector('[data-testid="memory-settings-confirm"]'));
		assert.ok(!sent.some(message => message.type === 'brain/heal'), 'purge waits for confirmation');
		(widget.root.querySelector('[data-testid="memory-settings-confirm-run"]') as HTMLButtonElement).click();
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-settings-confirm"]'), null);
		assert.ok(sent.some(message => message.type === 'brain/heal' && (message.data as { action?: string })?.action === 'prune_expired'));
		for (let i = 0; i < 5 && !store.state.memorySettingsResult; i++) {
			await timeout(0);
		}
		assert.ok(widget.root.querySelector('[data-testid="memory-settings-result"]')?.classList.contains('is-success'));
	});

	test('KN-376 Memory panel renders Overview, Memories, Sessions, Graph, and Settings', async () => {
		const { widget, store } = await mount();
		store.navigate('/memory');
		await timeout(0);
		store.patch({
			memoryTab: 'overview',
			memoryDashboard: {
				totalSessions: 2,
				totalEpisodic: 3,
				totalSemantic: 4,
				totalEntities: 5,
				totalEdges: 6,
				totalTags: 7,
				totalCollections: 1,
				healthStatus: 'healthy',
				healthScore: 91,
				healthGrade: 'A',
				tierCounts: { hot: 1, warm: 1, cold: 1 },
			},
			memoryEffectiveContext: {
				cAddr: 80,
				cUse: 12,
				w: 4096,
				recRolling: 0.85,
				answerableHorizon: 365,
				workingMemoryBudget: 100,
				tierTokens: { hot: 50, warm: 20, cold: 10 },
				levels: [
					{ id: 'M1', name: 'Sensory', tokens: 4, role: 'buffer', inCAddr: false, lifetime: 'turn' },
					{ id: 'M2', name: 'Working Memory', tokens: 4, role: 'buffer', inCAddr: false, lifetime: 'call' },
					{ id: 'M3', name: 'Session + tree', tokens: 20, role: 'store', inCAddr: true, lifetime: 'session' },
					{ id: 'M4', name: 'Semantic / episodic', tokens: 60, role: 'store', inCAddr: true, lifetime: 'stored' },
				],
			},
			memoryEbbinghausStats: { reviewDueCount: 1, avgRetention: 0.8, lambda: 0.05 },
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory"]'));
		for (const id of MEMORY_TAB_IDS) {
			assert.ok(widget.root.querySelector(`[data-testid="knox-gui-memory-tab-${id}"]`), id);
		}
		const overview = widget.root.querySelector('[data-testid="knox-gui-memory-overview"]')?.textContent ?? '';
		assert.ok(overview.includes('M1'));
		assert.ok(overview.includes('80%'));
		assert.ok(!overview.includes('λ=0.05'));
		assert.ok(widget.root.querySelector('[data-testid="memory-addressable-headline"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-addressable-stored"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-addressable-buffers"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-addressable-age"]'));
		assert.ok(overview.includes('C_addr'));
		assert.ok(overview.includes('C_use'));
		assert.ok(overview.includes('85.0%'));
		assert.ok(overview.includes('H_0.85'));
		assert.ok(overview.includes('365d'));
		assert.ok(overview.includes('Session + tree'));
		assert.ok(overview.includes('Working Memory'));
		assert.ok(!overview.includes('C_effective'));
		assert.ok(!overview.includes('C_eff'));

		store.patch({
			memoryTab: 'memories',
			memories: [{ id: '7', title: 'auth cookie', content: 'use httpOnly', category: 'insight', tier: 'hot', pinned: true }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-browser"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-row-7"]')?.textContent?.includes('auth cookie'));
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-row-inject-7"]'), null);

		store.patch({
			memoryTab: 'overview',
			memoryLastInject: [{ id: 7, kind: 'semantic', title: 'auth cookie', reason: 'lexical: jwt', evidence: ['jwt'] }],
			memoryDashboard: {
				...(store.state.memoryDashboard ?? { totalSessions: 0, totalEpisodic: 0, totalSemantic: 0, totalEntities: 0, totalEdges: 0 }),
				lastInject: [{ id: 7, kind: 'semantic', title: 'auth cookie', reason: 'lexical: jwt', evidence: ['jwt'] }],
			},
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-last-inject"]')?.textContent?.includes('injected last turn'));
		assert.ok(widget.root.querySelector('[data-testid="memory-last-inject"]')?.textContent?.includes('lexical: jwt'));
		store.patch({ memoryTab: 'memories' });
		assert.ok(widget.root.querySelector('[data-testid="memory-row-inject-7"]')?.textContent?.includes('injected last turn'));
		assert.ok(widget.root.querySelector('[data-testid="memory-row-inject-7"]')?.textContent?.includes('lexical: jwt'));

		store.patch({
			memoryTab: 'sessions',
			memorySessions: [{ id: 's1', title: 'Ship', messageCount: 3, updatedAt: '2026-09-26T00:00:00.000Z' }],
			memorySelectedSessionId: 's1',
			memorySessionHistory: { sessionId: 's1', episodic: [{ role: 'user', content: 'hi there' }], semantic: [], topics: ['auth'], tokenEstimate: 12, messageCount: 1 },
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-sessions"]')?.textContent?.includes('Ship'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-sessions"]')?.textContent?.includes('hi there'));

		store.patch({
			memoryTab: 'graph',
			memoryGraphStats: { totalEntities: 2, totalEdges: 1, entityTypes: { concept: 1 }, maxEntities: 5000, maxDepth: 3 },
			memoryGraphEntities: [{ id: 1, name: 'Auth', entityType: 'concept', mentionCount: 2 }],
			memoryExplore: {
				centerId: 1,
				centerName: 'Auth',
				entities: [{ id: 1, name: 'Auth', entityType: 'concept', mentionCount: 2 }, { id: 2, name: 'JWT', entityType: 'library', mentionCount: 1 }],
				edges: [{ id: 10, source: 1, target: 2, relationship: 'uses', weight: 1 }],
				depthReached: 1,
				entityDepths: { 1: 0, 2: 1 },
			},
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-graph"]')?.textContent?.includes('Auth'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-graph-depth"]')?.textContent?.includes('d1'));

		store.patch({
			memoryTab: 'recipes',
			memoryRecipes: [],
			memoryRecipeCapture: { captured: false, reason: 'no_mutation' },
			recipeSettings: { enabled: true, autoReplay: 'exact', selfImprove: true },
		});
		const emptyRecipes = widget.root.querySelector('[data-testid="knox-gui-memory-recipes"]');
		assert.ok(emptyRecipes?.textContent?.includes('Sending the same chat message twice does not create one'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-last-capture"]')?.textContent?.includes('did not edit files'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-save"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-empty"]'));

		store.patch({
			memoryTab: 'recipes',
			memoryRecipeCapture: { captured: true, title: 'Add lint', status: 'candidate' },
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-refuse"]'));

		store.patch({
			memoryTab: 'recipes',
			memoryRecipeLastMatch: { mode: 'suggest', why: 'similar', title: 'Create Button', score: 0.62, replayable: false },
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-last-match"]')?.textContent?.includes('Create Button'));

		store.patch({
			memoryTab: 'recipes',
			memoryRecipes: [
				{ id: 'rec1', title: 'Add lint script', status: 'verified', scope: 'project', uses: 5, ok: 5, reverted: 0, failedVerify: 0, files: 2, sourceCheckpointIds: ['abcdef1234'], skillEligible: true },
				{ id: 'rec2', title: 'Old recipe', status: 'retired', scope: 'project', uses: 1, ok: 0, reverted: 1, failedVerify: 0, files: 1, sourceCheckpointIds: [] },
				{ id: 'rec3', title: 'Lint candidate', status: 'candidate', scope: 'project', uses: 0, ok: 0, reverted: 0, failedVerify: 0, files: 1, oracleKind: 'build', sourceCheckpointIds: [] },
				{ id: 'rec4', title: 'Paused recipe', status: 'quarantined', scope: 'project', uses: 1, ok: 0, reverted: 1, failedVerify: 0, files: 1, sourceCheckpointIds: [] },
			],
			memoryRecipeCapture: undefined,
		});
		const recipesPane = widget.root.querySelector('[data-testid="knox-gui-memory-recipes"]');
		assert.ok(recipesPane?.textContent?.includes('Add lint script'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-retire-rec1"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-quarantine-rec1"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-rec1"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-replay-rec1"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-skill-project-rec1"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-checkpoint-rec1-abcdef12"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-retire-rec2"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-preview-rec2"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-replay-rec2"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-verify-rec3"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-restore-rec4"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-search"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-pin-rec1"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-toggle-rec1"]')?.getAttribute('aria-expanded'), 'false');
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-detail-rec1"]'), null);

		store.patch({
			memoryTab: 'recipes',
			memoryRecipes: [
				{ id: 'fam-a', title: 'Create Button', status: 'verified', scope: 'project', uses: 1, ok: 1, reverted: 0, failedVerify: 0, files: 1, sourceCheckpointIds: [], familyId: 'fam1', slots: [{ name: 'componentName', kind: 'identifier' }], slotValues: { componentName: 'Button' }, intentText: 'create a Button component', preconditions: [{ kind: 'file_exists', value: 'package.json' }] },
				{ id: 'fam-b', title: 'Create Card', status: 'verified', scope: 'project', uses: 1, ok: 1, reverted: 0, failedVerify: 0, files: 1, sourceCheckpointIds: [], familyId: 'fam1', slots: [{ name: 'componentName', kind: 'identifier' }], slotValues: { componentName: 'Card' } },
			],
			memorySelectedRecipeId: 'fam-a',
			memoryRecipePreview: '1 file(s), +12 -0\n--- src/Button.tsx',
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-family-fam1"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-toggle-fam-a"]')?.getAttribute('aria-expanded'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-detail-fam-a"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-inline-preview"]')?.textContent?.includes('src/Button.tsx'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-promote-scope-fam-a"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-intent-fam-a"]')?.textContent?.includes('create a Button'));

		store.patch({
			memoryTab: 'settings',
			memoryConfig: { retrieval_threshold: 0.35, retrieval_top_k: 50, auto_extract_enabled: true },
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-settings"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-settings"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-enabled"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-optimize"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-heal"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-export"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-purge"]'));
	});

	test('KN-377 find widget, session tabs, fatal banner, and composer accept/reject-all', async () => {
		const { widget, store } = await mount();
		const closedFind = widget.root.querySelector('[data-testid="knox-gui-find"]');
		assert.ok(closedFind);
		assert.ok(closedFind.classList.contains('is-closed'));
		assert.strictEqual(closedFind.getAttribute('inert'), '');
		widget.openFind();
		store.patch({
			history: [
				{ id: 'u1', role: 'user', content: 'how does auth work' },
				{ id: 'a1', role: 'assistant', content: 'use httpOnly cookies', contextItems: [{ name: 'auth.ts', content: 'cookie jar' }] },
			],
		});
		widget.controller.updateFind({ query: 'httpOnly' });
		const find = widget.root.querySelector('[data-testid="knox-gui-find"]');
		assert.ok(find);
		assert.ok(find.querySelector('input[data-knox-find-input]'));
		assert.ok(find.textContent?.includes('1'));
		assert.ok(widget.root.querySelector('[data-testid="history-row-1"]')?.classList.contains('knox-gui-msg-hit')
			|| widget.root.querySelector('.knox-gui-msg-hit-current')
			|| widget.root.querySelector('.knox-gui-msg-hit'));

		store.patch({
			showSessionTabs: true,
			tabs: [
				{ id: 'tab-empty', title: 'Chat 1', sessionId: 'empty' },
				{ id: 'tab-a', title: 'Auth', sessionId: 's1' },
				{ id: 'tab-b', title: 'Ship', sessionId: 's2' },
			],
			activeTabId: 'tab-a',
			sessionId: 's1',
		});
		const tabs = widget.root.querySelector('[data-testid="knox-gui-tabs"]');
		assert.ok(tabs);
		assert.strictEqual(tabs.getAttribute('role'), 'tablist');
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-tab-tab-empty"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-tab-tab-a"]')?.classList.contains('active'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-tab-tab-a"]')?.getAttribute('aria-selected'), 'true');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-tab-tab-b"]'));

		store.patch({ fatalConfig: true, route: KnoxGuiRoute.Chat });
		const fatal = widget.root.querySelector('[data-testid="knox-gui-fatal"]') as HTMLElement | null;
		assert.ok(fatal);
		assert.strictEqual(widget.root.lastElementChild, fatal);
		assert.ok(fatal.textContent?.includes('Error') || fatal.textContent?.includes('configuration') || fatal.textContent?.toLowerCase().includes('error'));

		store.patch({
			fatalConfig: false,
			find: { ...store.state.find, open: false },
			history: [],
			mode: 'edit',
			codeToEdit: [{ filepath: 'src/a.ts', range: { start: { line: 0 }, end: { line: 1 } } }],
			applyStates: [{ streamId: 'diff-1', filepath: 'src/a.ts', status: 'done' }],
		});
		const bar = widget.root.querySelector('[data-testid="knox-gui-accept-reject-all"]');
		assert.ok(bar);
		assert.ok(widget.root.querySelector('[data-testid="edit-accept-button"]'));
		assert.ok(widget.root.querySelector('[data-testid="edit-reject-button"]'));
		store.patch({ isStreaming: true });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-accept-reject-all"]')?.classList.contains('knox-gui-accept-reject-streaming'));
	});

	test('KP remaining widget: dialog, find, historical editor, images, jobs, settings', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			return {};
		});

		assert.ok(widget.root.querySelector('[data-testid="knox-gui-find"]')?.classList.contains('is-closed'));
		widget.openFind();
		const find = widget.root.querySelector('[data-testid="knox-gui-find"]')!;
		assert.ok(!find.classList.contains('is-closed'));
		const findInput = find.querySelector('input[data-knox-find-input]') as HTMLInputElement;
		findInput.value = 'abc';
		findInput.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(store.state.find.query, '');
		await timeout(320);
		assert.strictEqual(store.state.find.query, 'abc');
		widget.controller.updateFind({ query: '(', regex: true });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-find-regex"]')?.classList.contains('is-invalid'));
		assert.strictEqual(store.state.find.total, 0);
		widget.controller.closeFind();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-find"]')?.classList.contains('is-closed'));

		store.patch({
			history: [{ id: 'u1', role: 'user', content: '', images: ['data:image/png;base64,abc'] }],
			imagesSupported: true,
			markdownFormatting: false,
		});
		const historyEditor = widget.root.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
		assert.ok(historyEditor);
		assert.ok(historyEditor.dataset.placeholder);
		assert.notStrictEqual(historyEditor.dataset.placeholder, knoxGuiT('en', 'askAnything'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-image-thumbs"]'));
		(widget.root.querySelector('.knox-gui-thumb') as HTMLElement).click();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-image-viewer"]'));
		widget.closeImageViewer();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-image-viewer"]'), null);

		historyEditor.textContent = '@file';
		historyEditor.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(store.state.mentionOpen, false);
		assert.strictEqual(widget.controller.suggestTarget, undefined);

		const historyBox = widget.root.querySelector('.knox-gui-history-editor') as HTMLElement;
		historyBox.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true }));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-drop-overlay"]'));

		store.patch({
			history: [{
				id: 'u2',
				role: 'user',
				content: '',
				inputDoc: [
					{ type: 'codeBlock', code: 'const a = 1;', language: 'typescript', filepath: '/w/a.ts', range: { start: 0, end: 1 } },
					{ type: 'codeBlock', code: 'const b = 2;', language: 'typescript', filepath: '/w/b.ts' },
					{ type: 'paragraph', content: [] },
				],
			}],
		});
		const histChips = Array.from(widget.root.querySelectorAll<HTMLElement>('[data-testid="knox-gui-input-code-block"]'));
		assert.strictEqual(histChips.length, 2);
		assert.strictEqual(histChips[0].querySelector<HTMLElement>('.knox-gui-input-code-body')?.hidden, true);
		assert.strictEqual(histChips[1].querySelector<HTMLElement>('.knox-gui-input-code-body')?.hidden, false);

		store.patch({
			history: [{ id: 'a', role: 'assistant', content: 'done', toolCalls: [{ id: 't', name: 'builtin_edit_file', arguments: '{}', status: 'generated' }] }],
			input: 'hi',
			inputDoc: inputDocFromPlainText('hi'),
			isStreaming: false,
		});
		posted.length = 0;
		widget.submitFromComposer(false);
		assert.ok(posted.some(entry => entry.type === 'showToast' && JSON.stringify(entry.data).includes('Cannot submit message while awaiting tool confirmation')));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-text-dialog"]'), null);

		widget.controller.storageService.store(KNOX_GUI_MAIN_TEXT_ENTRY_KEY, '299', StorageScope.PROFILE, StorageTarget.MACHINE);
		widget.controller.storageService.remove(KNOX_GUI_MAIN_TEXT_ENTRY_SHOWN_KEY, StorageScope.PROFILE);
		store.patch({
			history: [],
			input: 'milestone',
			inputDoc: inputDocFromPlainText('milestone'),
			isStreaming: false,
		});
		widget.submitFromComposer(false);
		widget.render();
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-text-dialog"]'));
		widget.closeTextDialog();
		store.patch({ input: 'again', inputDoc: inputDocFromPlainText('again') });
		widget.submitFromComposer(false);
		widget.render();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-text-dialog"]'), null);

		store.patch({
			isStreaming: true,
			jobsPanelOpen: true,
			backgroundJobs: [{ id: 'j1', title: 'build', status: 'running', startedAt: Date.now() - 1500, kind: 'shell' }],
		});
		assert.ok(widget.root.querySelector('[data-testid="agent-job-kill-j1"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-send"]')?.classList.contains('knox-gui-cancel'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-history-attach-image"]')?.classList.contains('knox-gui-xs-hide')
			|| widget.root.querySelector('[data-testid="knox-gui-attach-image"]')?.classList.contains('knox-gui-xs-hide')
			|| widget.root.querySelector('.knox-gui-xs-hide'));

		store.patch({ overlay: 'models', profileType: 'cloud', profileId: 'p1', isStreaming: false, jobsPanelOpen: false, backgroundJobs: [] });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-open-config"]'));
		store.patch({ profileType: 'local' });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-open-config"]'));

		store.patch({ overlay: 'settings' });
		assert.ok(widget.root.querySelector('.knox-gui-settings-card h3.knox-gui-cyan'));
		assert.ok(widget.root.textContent?.includes('Harness judgments'));
		assert.strictEqual(widget.root.querySelector('[data-testid="memory-recipe-settings"]'), null, 'recipe switches live on Memory Settings, not Agent Settings');
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-jev-model"]'), null);
		store.patch({ jevEnabled: true, jevModel: 'jev' });
		const jevModel = widget.root.querySelector('[data-testid="knox-gui-jev-model"]') as HTMLSelectElement;
		assert.ok(jevModel);
		assert.deepStrictEqual([...jevModel.options].map(option => option.value), ['jev', 'google/gemini-decision-1']);
		jevModel.value = 'google/gemini-decision-1';
		jevModel.dispatchEvent(new Event('change'));
		assert.strictEqual(store.state.jevModel, 'google/gemini-decision-1');
		store.patch({ jevEnabled: false });
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-jev-model"]'), null);
		assert.ok(widget.root.querySelector('.knox-gui-number-step'));
		const numberInput = widget.root.querySelector('.knox-gui-number-field input') as HTMLInputElement;
		assert.ok(numberInput);
		const fontSize = store.state.fontSize;
		numberInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', bubbles: true, cancelable: true }));
		assert.strictEqual(store.state.fontSize, fontSize + 1);
		const nextNumberInput = widget.root.querySelector('.knox-gui-number-field input') as HTMLInputElement;
		nextNumberInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
		assert.strictEqual(store.state.fontSize, fontSize);
	});

	test('KP leftover: edit composer hide, historical Send, #, Exit Edit, spellcheck', async () => {
		const { widget, store } = await mount();
		const mainInput = widget.root.querySelector('[data-testid="knox-gui-input"]') as HTMLElement;
		assert.ok(mainInput);
		assert.strictEqual(mainInput.getAttribute('spellcheck'), 'false');

		store.patch({
			mode: 'edit',
			history: [],
			codeToEdit: [{ filepath: 'src/a.ts' }],
		});
		assert.ok(widget.root.querySelector('[data-testid="full-composer"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-exit-edit"]'));

		store.patch({
			mode: 'edit',
			history: [{ id: 'u1', role: 'user', content: 'edit me' }],
			codeToEdit: [{ filepath: 'src/a.ts' }],
			isStreaming: true,
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="full-composer"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="last-user-composer"], [data-testid="history-composer"]'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-history-exit-edit"]'));
		const historySend = widget.root.querySelector('[data-testid="knox-gui-history-send"]');
		assert.ok(historySend);
		assert.strictEqual(historySend.classList.contains('knox-gui-cancel'), false);
		const historyBar = widget.root.querySelector('.knox-gui-history-editor .knox-gui-input-bar');
		assert.ok(historyBar);
		assert.strictEqual(historyBar.classList.contains('knox-gui-input-bar--hidden'), false);
		const historyInput = widget.root.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
		assert.ok(historyInput);
		assert.strictEqual(historyInput.getAttribute('spellcheck'), 'false');

		historyInput.textContent = '#';
		historyInput.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(store.state.suggestCodeToEdit, true);

		(widget.root.querySelector('[data-testid="knox-gui-history-exit-edit"]') as HTMLElement).click();
		await timeout(0);
		assert.notStrictEqual(store.state.mode, 'edit');

		store.patch({
			mode: 'edit',
			history: [{ id: 'u1', role: 'user', content: 'edit me' }],
			codeToEdit: [{ filepath: 'src/a.ts' }],
			mentionOpen: false,
			slashOpen: false,
			suggestCodeToEdit: false,
		});
		const editor = widget.root.querySelector('[data-testid="knox-gui-history-input"]') as HTMLElement;
		editor.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
		await timeout(0);
		assert.notStrictEqual(store.state.mode, 'edit');
	});

	test('history row click loads the session transcript and leaves the overlay', async () => {
		const { widget, store } = await mount(message => {
			if (message.messageType === 'history/load') {
				const id = String((message.data as { id?: string } | undefined)?.id ?? '');
				if (id === 'sess-uuid') {
					return {
						sessionId: 'sess-uuid',
						title: 'Workspace Terminal Demo',
						history: [
							{ message: { role: 'user', content: [{ type: 'text', text: 'hello from history' }] } },
							{ message: { role: 'assistant', content: 'Hi! Ready to help.' } },
						],
					};
				}
				return {
					sessionId: id,
					title: 'leftover',
					history: [{ message: { role: 'user', content: [{ type: 'text', text: 'leftover transcript' }] } }],
				};
			}
			return {};
		});
		store.patch({
			overlay: 'history',
			sessionId: '',
			history: [],
			historySessions: [
				{ id: '', title: 'empty-id leftover', date: String(Date.now()) },
				{ id: 'sess-uuid', title: 'Workspace Terminal Demo', date: String(Date.now() - 60_000) },
			],
		});
		const uuidRow = widget.root.querySelector('[data-testid="knox-gui-overlay-history"] [data-session-id="sess-uuid"]') as HTMLElement | null;
		assert.ok(uuidRow);
		uuidRow.click();
		await timeout(0);
		assert.strictEqual(store.state.overlay, null);
		assert.strictEqual(store.state.sessionId, 'sess-uuid');
		assert.ok(widget.root.textContent?.includes('hello from history'));
		assert.ok(widget.root.textContent?.includes('Hi! Ready to help.'));
		assert.ok(widget.root.querySelector('[data-testid="chat-virtual-list"]'));

		store.patch({
			overlay: 'history',
			sessionId: '',
			history: [],
			historySessions: [
				{ id: '', title: 'empty-id leftover', date: String(Date.now()) },
			],
		});
		const leftover = widget.root.querySelector('[data-testid="knox-gui-overlay-history"] [data-session-id=""]') as HTMLElement | null;
		assert.ok(leftover);
		leftover.click();
		await timeout(0);
		assert.strictEqual(store.state.overlay, null);
		assert.ok(widget.root.textContent?.includes('leftover transcript'));
	});

	test('KP leftover: thumbs above editor, prompts unprefixed, history delete tooltip, calling cancel', async () => {
		const posted: string[] = [];
		const { widget, store } = await mount(message => {
			posted.push(message.messageType);
		});
		store.patch({
			overlay: null,
			imagesSupported: true,
			images: [{ name: 'shot.png', imageUrl: 'data:image/png;base64,aaaa' }],
		});
		const wrap = widget.root.querySelector('.knox-gui-editor') as HTMLElement;
		const thumbs = wrap.querySelector('[data-testid="knox-gui-image-thumbs"]') as HTMLElement;
		const editor = wrap.querySelector('[data-testid="knox-gui-input"]') as HTMLElement;
		assert.ok(thumbs && editor);
		assert.ok(thumbs.compareDocumentPosition(editor) & Node.DOCUMENT_POSITION_FOLLOWING);

		store.patch({
			overlay: 'prompts',
			slashCommands: [{ name: 'commit', description: 'Commit changes', prompt: 'commit the work' }],
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-prompt-name')?.textContent, 'commit');

		store.patch({
			overlay: 'history',
			historySelectionMode: true,
			historySelected: ['a', 'b'],
			historySessions: [
				{ id: 'a', title: 'One', date: String(Date.now()) },
				{ id: 'b', title: 'Two', date: String(Date.now() - 1000) },
			],
		});
		const del = widget.root.querySelector('.knox-gui-history-delete-btn') as HTMLButtonElement;
		assert.ok(del);
		assert.ok(del.title.includes('2'));

		store.patch({
			overlay: null,
			isStreaming: true,
			history: [{
				id: 'a1',
				role: 'assistant',
				content: '',
				toolCalls: [{ id: 't1', name: 'builtin_run_terminal_command', arguments: '{}', status: 'calling' }],
			}],
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="tool-calling-cancel"]'), null);
		const cancel = widget.root.querySelector('[data-testid="knox-gui-send"]') as HTMLButtonElement;
		assert.ok(cancel?.classList.contains('knox-gui-cancel'));
		posted.length = 0;
		cancel.click();
		await timeout(0);
		assert.ok(posted.includes('abort'));
		assert.ok(posted.includes('tools/cancel'));
		assert.strictEqual(store.state.isStreaming, false);
	});

	test('history overlay supports search, shift-range select, select-all, and bulk delete', async () => {
		const posted: string[] = [];
		const { widget, store } = await mount(message => {
			posted.push(message.messageType);
			return {};
		});
		const now = Date.now();
		store.patch({
			overlay: 'history',
			sessionId: 'a',
			historySessions: [
				{ id: 'a', title: 'Alpha login form', date: String(now), workspaceDirectory: '/tmp/demo' },
				{ id: 'b', title: 'Beta notes', date: String(now - 1000), workspaceDirectory: '/tmp/other' },
				{ id: 'c', title: 'Gamma kernel', date: String(now - 2000), workspaceDirectory: '/tmp/demo' },
			],
		});
		assert.ok(widget.root.querySelector('[data-testid="history-count"]')?.textContent?.includes('3'));
		assert.ok(widget.root.querySelector('[data-session-id="a"]')?.classList.contains('current'));
		const search = widget.root.querySelector('[data-testid="history-search"]') as HTMLInputElement;
		search.value = 'demo';
		search.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(store.state.historyQuery, 'demo');
		assert.strictEqual(widget.root.querySelectorAll('[data-testid="knox-gui-overlay-history"] [data-session-id]').length, 2);
		store.patch({ historyQuery: '' });

		widget.root.querySelector('[data-testid="history-select"]')!.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		assert.strictEqual(store.state.historySelectionMode, true);
		widget.root.querySelector('[data-session-id="a"]')!.dispatchEvent(new MouseEvent('click', { bubbles: true }));
		widget.root.querySelector('[data-session-id="c"]')!.dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }));
		assert.deepStrictEqual(store.state.historySelected.slice().sort(), ['a', 'b', 'c']);
		assert.ok(widget.root.querySelector('[data-testid="history-selected-count"]')?.textContent?.includes('3'));
		assert.ok(widget.root.querySelector('.knox-gui-history-delete-btn')?.textContent?.includes('3'));

		(widget.root.querySelector('[data-testid="history-clear"]') as HTMLButtonElement).click();
		assert.deepStrictEqual(store.state.historySelected, []);
		(widget.root.querySelector('[data-testid="history-select-all"]') as HTMLButtonElement).click();
		assert.deepStrictEqual(store.state.historySelected.slice().sort(), ['a', 'b', 'c']);

		widget.root.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
		assert.strictEqual(store.state.historySelectionMode, false);

		widget.root.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', metaKey: true, ctrlKey: true, bubbles: true }));
		assert.strictEqual(store.state.historySelectionMode, true);
		assert.strictEqual(store.state.historySelected.length, 3);

		(widget.root.querySelector('[data-testid="history-delete"]') as HTMLButtonElement).click();
		const alert = widget.root.querySelector('[data-testid="knox-gui-history-delete"] .knox-gui-alert-dialog') as HTMLElement | null;
		assert.ok(alert);
		assert.strictEqual(alert.getAttribute('role'), 'alertdialog');
		assert.ok(widget.root.querySelector('.knox-gui-alert-dialog-title.is-destructive')?.textContent?.includes('Delete Conversations'));
		assert.ok(widget.root.querySelector('.knox-gui-alert-dialog-lead')?.textContent?.includes('3'));
		assert.ok(widget.root.querySelector('.knox-gui-alert-dialog-muted')?.textContent);
		const cancel = widget.root.querySelector('[data-testid="history-delete-cancel"]') as HTMLButtonElement;
		const confirm = widget.root.querySelector('[data-testid="history-delete-confirm"]') as HTMLButtonElement;
		assert.ok(cancel.classList.contains('is-cancel'));
		assert.ok(confirm.classList.contains('is-destructive'));
		assert.ok(!confirm.classList.contains('knox-gui-icon-btn'));
		assert.ok(!cancel.classList.contains('knox-gui-icon-btn'));
		cancel.click();
		assert.strictEqual(store.state.historyConfirmDelete, false);
		assert.strictEqual(store.state.historySelected.length, 3);

		(widget.root.querySelector('[data-testid="history-delete"]') as HTMLButtonElement).click();
		posted.length = 0;
		(widget.root.querySelector('[data-testid="history-delete-confirm"]') as HTMLButtonElement).click();
		await timeout(0);
		assert.ok(posted.filter(type => type === 'history/delete').length >= 1);
		assert.strictEqual(store.state.overlay, 'history');
		assert.deepStrictEqual(store.state.historySessions, []);
		assert.notStrictEqual(store.state.sessionId, 'a');
	});

	test('OpenRouter catalog renders fixture models and cannotLoadModels when empty', async () => {
		const { widget, store } = await mount(message => {
			if (message.messageType === 'openrouter/listModels') {
				return [{ id: 'anthropic/claude-sonnet-4.6', name: 'Claude Sonnet 4.6', supported_parameters: ['tools'] }];
			}
			return {};
		});
		store.navigate('/addModel/provider/openrouter');
		store.patch({
			openrouterModelsLoading: false,
			openrouterModels: [
				{ title: 'Claude Sonnet 4.6', model: 'anthropic/claude-sonnet-4.6', category: 'Anthropic', contextLength: 200000, supportsTools: true },
			],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-openrouter-search"]'));
		assert.ok(widget.root.querySelector('[data-model="anthropic/claude-sonnet-4.6"]'));
		assert.ok(widget.root.textContent?.includes('Claude Sonnet 4.6'));
		store.patch({ openrouterModels: [], openrouterModelsLoading: false });
		assert.ok(widget.root.textContent?.includes('Can not load models'));
	});

	test('OpenRouter OAuth row covers disconnected, in_progress, connected, and connect paths', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			return {};
		});
		store.navigate('/addModel/provider/openrouter');
		store.patch({
			openrouterModelsLoading: false,
			openrouterModels: [
				{ title: 'Claude Sonnet 4.6', model: 'anthropic/claude-sonnet-4.6', category: 'Anthropic', contextLength: 200000, supportsTools: true },
			],
			openrouterSelectedModel: 'anthropic/claude-sonnet-4.6',
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-openrouter-sign-in"]'));
		assert.ok(widget.root.textContent?.includes('Sign in with OpenRouter'));
		assert.ok(catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6', 'knox-gui-openrouter-connect').disabled);
		(widget.root.querySelector('[data-testid="knox-gui-openrouter-sign-in"]') as HTMLButtonElement).click();
		assert.ok(posted.some(item => item.type === 'openrouter/oauth/start'));

		posted.length = 0;
		store.patch({ openrouterOauthStatus: 'waiting_for_consent', openrouterOauthConnected: false });
		assert.ok(widget.root.textContent?.includes('Waiting for browser'));
		(widget.root.querySelector('[data-testid="knox-gui-openrouter-cancel"]') as HTMLButtonElement).click();
		assert.ok(posted.some(item => item.type === 'openrouter/oauth/cancel'));

		store.patch({
			openrouterOauthStatus: 'failed',
			openrouterOauthConnected: false,
			openrouterOauthError: 'denied',
		});
		assert.ok(widget.root.textContent?.includes('Sign-in was denied'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-openrouter-sign-in"]'));

		posted.length = 0;
		store.patch({
			openrouterOauthStatus: 'success',
			openrouterOauthConnected: true,
			openrouterOauthHandle: 'KnoxCoder',
			openrouterOauthKeyHash: 'deadbeef',
			openrouterOauthError: undefined,
		});
		assert.ok(widget.root.textContent?.includes('Connected as KnoxCoder'));
		assert.ok(!catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6', 'knox-gui-openrouter-connect').disabled);
		(widget.root.querySelector('[data-testid="knox-gui-openrouter-manage-key"]') as HTMLButtonElement).click();
		assert.ok(posted.some(item => item.type === 'openUrl' && String(item.data).includes('/keys/deadbeef')));
		posted.length = 0;
		(widget.root.querySelector('[data-testid="knox-gui-openrouter-sign-out"]') as HTMLButtonElement).click();
		assert.ok(posted.some(item => item.type === 'openrouter/oauth/signOut'));

		posted.length = 0;
		store.patch({
			openrouterOauthStatus: 'success',
			openrouterOauthConnected: true,
			openrouterOauthHandle: 'KnoxCoder',
			addModelDraft: {},
		});
		catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6', 'knox-gui-openrouter-connect').click();
		const oauthAdd = posted.find(item => item.type === 'config/addModel') as { data?: { model?: Record<string, unknown> } } | undefined;
		assert.ok(oauthAdd);
		assert.strictEqual(oauthAdd?.data?.model?.provider, 'openrouter');
		assert.ok(!oauthAdd?.data?.model?.apiKey);

		posted.length = 0;
		store.navigate('/addModel/provider/openrouter');
		store.patch({
			openrouterOauthConnected: false,
			openrouterOauthStatus: 'idle',
			openrouterOauthHandle: undefined,
			openrouterOauthKeyHash: undefined,
			openrouterModelsLoading: false,
			openrouterModels: [
				{ title: 'GPT-4o', model: 'openai/gpt-4o', category: 'OpenAI', contextLength: 128000 },
			],
			openrouterSelectedModel: 'openai/gpt-4o',
			addModelDraft: { apiKey: 'sk-or-v1-paste' },
		});
		assert.ok(!catalogConnect(widget.root, 'openai/gpt-4o', 'knox-gui-openrouter-connect').disabled);
		catalogConnect(widget.root, 'openai/gpt-4o', 'knox-gui-openrouter-connect').click();
		const pastedAdd = posted.find(item => item.type === 'config/addModel') as { data?: { model?: Record<string, unknown> } } | undefined;
		assert.strictEqual(pastedAdd?.data?.model?.provider, 'openrouter');
		assert.strictEqual(pastedAdd?.data?.model?.apiKey, 'sk-or-v1-paste');
	});

	test('Settings Models catalog can switch to OpenRouter sign-in without mixing KnoxChat OAuth', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store, commands } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			if (message.messageType === 'openrouter/listModels') {
				return [{ id: 'anthropic/claude-sonnet-4.6', name: 'Claude Sonnet 4.6', supported_parameters: ['tools'] }];
			}
			return {};
		});
		store.lockView(KnoxGuiRoute.Config);
		store.patch({
			settingsTab: 'models',
			addModelRole: 'chat',
			addModelModalProvider: 'knoxchat',
			knoxChatModelsLoading: false,
			knoxChatModels: [{ title: 'GPT-4o', model: 'openai/gpt-4o', category: 'OpenAI', contextLength: 128000 }],
			openrouterModelsLoading: false,
			openrouterModels: [{ title: 'Claude Sonnet 4.6', model: 'anthropic/claude-sonnet-4.6', category: 'Anthropic', contextLength: 200000, supportsTools: true }],
		});
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-model-catalog"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-add-model-form-title'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-settings-models"] .knox-gui-add-model-label'), null);
		assert.ok(widget.root.querySelector('.knox-gui-add-model-toolbar'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-add-model-toolbar [data-testid="knox-gui-add-model-connect"]'), null);
		assert.ok(catalogConnect(widget.root, 'openai/gpt-4o'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-open-config"]'), null);
		assert.strictEqual(widget.root.querySelector('.knox-gui-add-model-subtext'), null);
		assert.ok(!widget.root.textContent?.includes('This setting will update your'));
		assert.ok(!widget.root.textContent?.includes('Add models for this profile'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-toggle"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-toggle"]')?.getAttribute('role'), 'tablist');
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-knoxchat"]')?.getAttribute('role'), 'tab');
		const tabLogos = widget.root.querySelectorAll('.knox-gui-add-model-provider-logo');
		assert.strictEqual(tabLogos.length, 2);
		assert.ok(widget.root.textContent?.includes('KnoxStudio'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-knoxchat"]')?.classList.contains('selected'));
		assert.ok(widget.root.textContent?.includes('Sign in with KnoxStudio'));
		assert.ok(!widget.root.textContent?.includes('Sign in with OpenRouter'));
		assert.ok(!widget.root.querySelector('[data-testid="knox-gui-openrouter-sign-in"]'));

		(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-openrouter"]') as HTMLButtonElement).click();
		await timeout(0);
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-openrouter"]')?.classList.contains('selected'));
		assert.ok(widget.root.textContent?.includes('Sign in with OpenRouter'));
		assert.ok(!widget.root.textContent?.includes('Sign in with KnoxStudio'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-openrouter-sign-in"]'));
		assert.ok(catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6').disabled);

		store.patch({
			openrouterOauthStatus: 'success',
			openrouterOauthConnected: true,
			openrouterOauthHandle: 'KnoxCoder',
			openrouterSelectedModel: 'anthropic/claude-sonnet-4.6',
		});
		assert.ok(widget.root.textContent?.includes('Connected as KnoxCoder'));
		assert.ok(!catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6').disabled);
		posted.length = 0;
		catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6').click();
		const oauthAdd = posted.find(item => item.type === 'config/addModel') as { data?: { model?: Record<string, unknown> } } | undefined;
		assert.strictEqual(oauthAdd?.data?.model?.provider, 'openrouter');
		assert.ok(!oauthAdd?.data?.model?.apiKey);
		assert.ok(catalogConnect(widget.root, 'anthropic/claude-sonnet-4.6').disabled);
		assert.strictEqual(store.state.oauthConnected, false);
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		widget.controller.closeAddModelModal();
		assert.strictEqual(store.state.addModelRole, undefined);
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		commands.length = 0;
		widget.controller.openAddModel('chat');
		assert.strictEqual(store.state.settingsTab, 'models');
		assert.strictEqual(store.state.addModelModalProvider, 'openrouter');
		assert.ok(!commands.includes(KNOX_OPEN_SETTINGS_COMMAND_ID));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-add-model-provider-openrouter"]')?.classList.contains('selected'));
		assert.ok(widget.root.textContent?.includes('Connected as KnoxCoder'));
	});

	test('Settings Models Connect is inactive when the selected catalog model is already connected', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			return {};
		});
		store.lockView(KnoxGuiRoute.Config);
		store.patch({
			settingsTab: 'models',
			addModelModalProvider: 'openrouter',
			openrouterOauthStatus: 'success',
			openrouterOauthConnected: true,
			openrouterOauthHandle: 'KnoxCoder',
			openrouterSelectedModel: 'anthropic/claude-haiku-5.5',
			openrouterModelsLoading: false,
			openrouterModels: [
				{ title: 'Anthropic: Claude Haiku 5.5', model: 'anthropic/claude-haiku-5.5', category: 'Anthropic', contextLength: 128000 },
				{ title: 'Anthropic: Claude Sonnet 5.5', model: 'anthropic/claude-sonnet-5.5', category: 'Anthropic', contextLength: 200000 },
			],
			models: [{ title: 'Anthropic: Claude Haiku 5.5', provider: 'openrouter', model: 'anthropic/claude-haiku-5.5' }],
			modelTitle: 'Anthropic: Claude Haiku 5.5',
		});
		const connect = catalogConnect(widget.root, 'anthropic/claude-haiku-5.5');
		assert.ok(connect.disabled);
		assert.strictEqual(connect.title, knoxGuiT('en', 'alreadyConnected'));
		posted.length = 0;
		connect.click();
		assert.ok(!posted.some(item => item.type === 'config/addModel'));

		const next = catalogConnect(widget.root, 'anthropic/claude-sonnet-5.5');
		assert.ok(!next.disabled);
		assert.strictEqual(next.title, '');
	});

	test('Settings Models Connect is on the catalog row, not the toolbar', async () => {
		const posted: Array<{ type: string; data: unknown }> = [];
		const { widget, store } = await mount(message => {
			posted.push({ type: message.messageType, data: message.data });
			return {};
		});
		store.lockView(KnoxGuiRoute.Config);
		store.patch({
			settingsTab: 'models',
			addModelModalProvider: 'openrouter',
			openrouterOauthStatus: 'success',
			openrouterOauthConnected: true,
			openrouterOauthHandle: 'knox',
			openrouterSelectedModel: 'anthropic/claude-fable-5.2',
			openrouterModelsLoading: false,
			openrouterModels: [
				{ title: 'Anthropic: Claude Fable 5.2', model: 'anthropic/claude-fable-5.2', category: 'Anthropic', contextLength: 1_000_000, maxTokens: 128000 },
				{ title: 'Knox-Studio', model: 'knox/knox-studio', category: 'Anthropic', contextLength: Number.POSITIVE_INFINITY, maxTokens: 128000 },
			],
		});
		assert.strictEqual(widget.root.querySelector('.knox-gui-add-model-toolbar [data-testid="knox-gui-add-model-connect"]'), null);
		const row = widget.root.querySelector('[data-model="knox/knox-studio"]') as HTMLElement;
		const actions = row.querySelector('.knox-gui-knoxchat-item-actions') as HTMLElement;
		assert.ok(actions.querySelector('.knox-gui-knoxchat-caps'));
		assert.ok(actions.querySelector('.knox-gui-knoxchat-caps')?.nextElementSibling?.classList.contains('knox-gui-knoxchat-item-connect'));
		assert.ok(row.querySelector('.knox-gui-knoxchat-item-top .knox-gui-knoxchat-meta'));
		assert.ok(row.querySelector('.knox-gui-knoxchat-item-connect'));
		assert.ok(!row.classList.contains('is-selected'));
		posted.length = 0;
		catalogConnect(widget.root, 'knox/knox-studio').click();
		const added = posted.find(item => item.type === 'config/addModel') as { data?: { model?: Record<string, unknown> } } | undefined;
		assert.strictEqual(added?.data?.model?.model, 'knox/knox-studio');
		assert.strictEqual(store.state.openrouterSelectedModel, 'knox/knox-studio');
	});

	test('search filters KnoxChat models, history, checkpoints, and memories without remounting the input', async () => {
		const { widget, store } = await mount();
		store.navigate('/addModel/provider/knoxchat');
		store.patch({
			oauthConnected: true,
			knoxChatModelsLoading: false,
			knoxChatModels: [
				{ title: 'DeepSeek: DeepSeek V4.1 Flash', model: 'deepseek/deepseek-v4.1-flash', category: 'DeepSeek', contextLength: 1_000_000, supportsTools: true, supportsReasoning: true, modalities: ['text', 'image'] },
				{ title: 'DeepSeek-V4.1-Flash', model: 'knoxchat/flash', category: 'KnoxStudio', contextLength: 1_000_000 },
				{ title: 'GPT-4o', model: 'openai/gpt-4o', category: 'OpenAI', contextLength: 128_000 },
			],
		});
		const knoxSearch = widget.root.querySelector('[data-testid="knox-gui-knoxchat-search"]') as HTMLInputElement;
		assert.ok(knoxSearch);
		knoxSearch.value = 'deepseek';
		knoxSearch.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-knoxchat-search"]'), knoxSearch);
		assert.strictEqual((widget.root.querySelector('[data-model="deepseek/deepseek-v4.1-flash"]') as HTMLElement).hidden, false);
		assert.strictEqual((widget.root.querySelector('[data-model="knoxchat/flash"]') as HTMLElement).hidden, false);
		assert.strictEqual((widget.root.querySelector('[data-model="openai/gpt-4o"]') as HTMLElement).hidden, true);
		assert.ok(widget.root.textContent?.includes('DeepSeek'));
		assert.ok(widget.root.textContent?.includes('KnoxStudio'));

		store.navigate('/');
		store.patch({
			overlay: 'history',
			historySessions: [
				{ id: 'a', title: 'Alpha login form', date: String(Date.now()), workspaceDirectory: '/tmp/demo' },
				{ id: 'b', title: 'Beta notes', date: String(Date.now() - 1000), workspaceDirectory: '/tmp/other' },
			],
		});
		const historySearch = widget.root.querySelector('[data-testid="history-search"]') as HTMLInputElement;
		historySearch.value = 'alpha';
		historySearch.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(widget.root.querySelector('[data-testid="history-search"]'), historySearch);
		assert.ok(widget.root.querySelector('[data-session-id="a"]'));
		assert.ok(!widget.root.querySelector('[data-session-id="b"]'));

		const node = (id: string, description: string): IKnoxGuiCheckpointNode => ({
			id, description, created: new Date().toISOString(), kind: 'manual', tags: [], shortId: id, pinned: false, changedPaths: [], parents: [], fileChanges: { added: 0, modified: 0, deleted: 0 },
		});
		store.navigate('/checkpoint-graph');
		store.patch({
			checkpointShell: { state: 'ready', checkpointCount: 2 },
			checkpointView: 'checkpoints',
			checkpoints: [node('cp-a', 'login form'), node('cp-b', 'unrelated')],
		});
		const checkpointSearch = widget.root.querySelector('.knox-gui-cpl-search.has-clear input') as HTMLInputElement;
		assert.ok(checkpointSearch);
		checkpointSearch.value = 'login';
		checkpointSearch.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(widget.root.querySelector('.knox-gui-cpl-search.has-clear input'), checkpointSearch);
		assert.strictEqual((widget.root.querySelector('[data-checkpoint-id="cp-a"]') as HTMLElement).hidden, false);
		assert.strictEqual((widget.root.querySelector('[data-checkpoint-id="cp-b"]') as HTMLElement).hidden, true);

		store.navigate('/memory');
		store.patch({
			memoryTab: 'memories',
			memories: [
				{ id: '1', title: 'auth cookie', content: 'use httpOnly', category: 'insight', createdAt: new Date().toISOString() },
				{ id: '2', title: 'unrelated', content: 'other', category: 'general', createdAt: new Date().toISOString() },
			],
		});
		const memorySearch = widget.root.querySelector('.knox-gui-memory-search input') as HTMLInputElement;
		assert.ok(memorySearch);
		memorySearch.value = 'auth';
		memorySearch.dispatchEvent(new Event('input', { bubbles: true }));
		assert.strictEqual(widget.root.querySelector('.knox-gui-memory-search input'), memorySearch);
		assert.strictEqual((widget.root.querySelector('[data-memory-id="1"]') as HTMLElement).hidden, false);
		assert.strictEqual((widget.root.querySelector('[data-memory-id="2"]') as HTMLElement).hidden, true);
	});
	test('NP-03 duplicate assistant replies hide their text even on the last row, but keep reasoning and tools', async () => {
		const { widget, store } = await mount();
		const user: IKnoxGuiHistoryItem = { id: 'u', role: 'user', content: 'hi' };
		const tool = { id: 't1', name: 'builtin_read_file', arguments: '{}', status: 'done' as const };
		store.patch({
			isStreaming: false,
			history: [
				user,
				{ id: 'a1', role: 'assistant', content: 'same reply' },
				{ id: 'a2', role: 'assistant', content: 'same reply', thinking: 'why again', thinkingCollapsed: false, toolCalls: [tool] },
				{ id: 'a3', role: 'assistant', content: 'same reply' },
			],
		});
		const replies = widget.root.querySelectorAll('.knox-gui-msg.assistant .knox-gui-stream-body');
		assert.strictEqual(replies.length, 1, 'only the first reply text is painted; duplicates (including the last row) are hidden');
		assert.ok(widget.root.querySelector('#agent-activity-reasoning_a2'), 'duplicate row with tool calls still mounts its reasoning card');
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-tool"]'), 'duplicate row with tool calls still mounts its tools');
	});
	test('K-041 long reads collapse and the head is keyboard reachable', async () => {
		const { widget, store } = await mount();
		const long = Array.from({ length: 40 }, (_, i) => `row ${i}`).join('\n');
		store.patch({
			mode: 'agent',
			isStreaming: false,
			history: [
				{ id: 'u', role: 'user', content: 'fix it', createdAt: '2026-10-03T10:00:00.000Z' },
				{
					id: 'a1', role: 'assistant', content: 'done', createdAt: '2026-10-03T10:00:09.000Z',
					toolCalls: [
						{ id: 'r1', name: 'builtin_read_file', arguments: '{"filepath":"a.ts"}', parsedArgs: { filepath: 'a.ts' }, status: 'done', output: long },
						{ id: 'e1', name: 'builtin_edit_file', arguments: '{}', parsedArgs: { filepath: 'a.ts', old_string: 'x', new_string: 'y\nz' }, status: 'done', output: '[soul checkpoint=cp-turn]' },
					],
				},
			],
		});
		assert.strictEqual(widget.root.querySelectorAll('[data-testid="turn-summary"]').length, 0);
		const readCard = widget.root.querySelector('[data-testid="knox-gui-tool"][data-tool-id="r1"]')!;
		assert.strictEqual(readCard.querySelector('.knox-gui-tool-body'), null, 'long read result starts collapsed');
		const head = readCard.querySelector<HTMLElement>('[data-testid="tool-head"]')!;
		assert.strictEqual(head.tabIndex, 0);
		assert.strictEqual(head.getAttribute('aria-expanded'), 'false');
		head.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
		const reopened = widget.root.querySelector('[data-testid="knox-gui-tool"][data-tool-id="r1"]')!;
		assert.ok(reopened.querySelector('.knox-gui-tool-body'), 'Enter on the head opens it');
	});
	test('title-only tool cards stay compact and keep the header on one line', async () => {
		const { widget, store } = await mount();
		store.patch({
			tools: [{
				group: 'Built-In',
				name: 'builtin_plan',
				displayTitle: 'Plan',
				hasAlready: 'updated the task plan',
			}, {
				group: 'Built-In',
				name: 'builtin_run_terminal_command',
				displayTitle: 'Run Command',
				hasAlready: 'already run the following terminal command:',
			}],
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{
					id: 'a', role: 'assistant', content: '',
					toolCalls: [
						{ id: 'plan', name: 'builtin_plan', arguments: '{}', status: 'done', parsedArgs: {}, output: 'ok' },
						{
							id: 'sh',
							name: 'builtin_run_terminal_command',
							arguments: '{"command":"cargo build --release"}',
							parsedArgs: { command: 'cargo build --release' },
							status: 'done',
							output: 'Finished',
							collapsed: true,
						},
					],
				},
			],
		});
		const plan = widget.root.querySelector('[data-testid="knox-gui-tool"][data-tool-id="plan"]')!;
		const shell = widget.root.querySelector('[data-testid="knox-gui-tool"][data-tool-id="sh"]')!;
		assert.strictEqual(plan.querySelector('.knox-gui-tool-body'), null, 'plan output is not a code body, so the card stays header-only');
		assert.strictEqual(plan.querySelector('[data-testid="tool-head"]')?.getAttribute('aria-expanded'), 'false');
		assert.ok(plan.querySelector('.knox-gui-tool-status-copy'), 'title sits in the shared header copy row');
		assert.ok((plan.querySelector('.knox-gui-tool-status-text')?.textContent ?? '').includes('Updated the task plan'));
		assert.ok(shell.querySelector('[data-testid="tool-call-summary"]')?.textContent?.includes('cargo build --release'));
		assert.ok(shell.querySelector('.knox-gui-tool-head-right .knox-gui-collapse-chevron'));
	});
	test('NP-09 pasting text alongside a file still inserts the text when the model has no image support', async () => {
		const { widget, store } = await mount();
		store.patch({ imagesSupported: false });
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		editor.focus();
		const data = new DataTransfer();
		data.setData('text/plain', 'pasted text');
		data.items.add(new File(['x'], 'shot.png', { type: 'image/png' }));
		const event = new ClipboardEvent('paste', { clipboardData: data, cancelable: true, bubbles: true });
		editor.dispatchEvent(event);
		assert.strictEqual(event.defaultPrevented, true);
		assert.ok(editor.textContent?.includes('pasted text'), 'text must not be swallowed by the file');
		assert.strictEqual(store.state.images.length, 0, 'unsupported image files are ignored');
	});
	test('Copy of a Knox selection is claimed so the workbench does not copy the editor', async () => {
		const { widget, store } = await mount();
		store.patch({
			isStreaming: true,
			history: [
				{ id: 'u', role: 'user', content: 'hi' },
				{ id: 'a', role: 'assistant', content: 'alpha beta' },
			],
		});
		const node = widget.root.querySelector('.knox-gui-stream-body') as HTMLElement;
		assert.ok(node.textContent?.includes('alpha'));
		const selection = document.getSelection()!;
		selection.removeAllRanges();
		assert.strictEqual(copyKnoxDocumentSelection(), false, 'no selection is not handled');
		const range = document.createRange();
		range.selectNodeContents(node);
		selection.addRange(range);
		assert.ok(selection.toString().includes('alpha'));
		assert.strictEqual(copyKnoxDocumentSelection(), true);
	});

	test('Cmd+A in the composer selects only the composer text, never the code editor', async () => {
		const { widget, store } = await mount();
		store.setInputDoc(inputDocFromPlainText('Use rust to create a snake game'));
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		editor.focus();
		assert.strictEqual(document.activeElement, editor);
		document.getSelection()?.removeAllRanges();

		// This is what `editor.action.selectAll` calls for the focused element (see knoxGuiEditCommands.ts).
		assert.strictEqual(runKnoxEditCommand('selectAll', document.activeElement), true, 'handled inside Knox so the workbench does not fall back to the editor');
		const selection = document.getSelection()!;
		assert.strictEqual(selection.toString(), 'Use rust to create a snake game');
		assert.ok(editor.contains(selection.anchorNode) && editor.contains(selection.focusNode));
	});
	test('Select All override is registered ahead of the workbench generic-dom fallback', async () => {
		const { widget, store } = await mount();
		store.setInputDoc(inputDocFromPlainText('hello world'));
		const editor = widget.root.querySelector<HTMLElement>('[data-testid="knox-gui-input"]')!;
		editor.focus();
		document.getSelection()?.removeAllRanges();
		const accessor = { get: () => ({ trace() { } }) } as unknown as ServicesAccessor;
		SelectAllCommand.runCommand(accessor, undefined);
		assert.strictEqual(document.getSelection()!.toString(), 'hello world');
	});
	test('Select All leaves native inputs to the workbench and selects the page for non-editable focus', async () => {
		const { widget, store } = await mount();
		store.patch({ find: { ...store.state.find, open: true } });
		const input = widget.root.querySelector<HTMLInputElement>('input');
		assert.ok(input, 'find input is rendered');
		input.focus();
		assert.strictEqual(runKnoxEditCommand('selectAll', input), false, 'native <input> keeps the workbench execCommand path');

		const outside = document.createElement('button');
		document.body.appendChild(outside);
		disposables.add({ dispose: () => outside.remove() });
		outside.focus();
		assert.strictEqual(runKnoxEditCommand('selectAll', outside), false, 'focus outside Knox is not ours');

		const button = widget.root.querySelector<HTMLElement>('button')!;
		button.focus();
		assert.strictEqual(runKnoxEditCommand('selectAll', button), true, 'focus on a Knox control selects the Knox page, not the code editor');
		const selection = document.getSelection()!;
		assert.ok(selection.rangeCount && widget.root.contains(selection.anchorNode));
	});
	test('Undo / Redo in the composer step the composer history instead of the code editor', async () => {
		const { widget, store } = await mount();
		const text = () => store.state.inputDoc.map(block => JSON.stringify(block)).join('');
		store.patch({ inputFocused: true }); // real typing always follows a focus state change, which is when undo recording starts
		const empty = text();
		store.setInputDoc(inputDocFromPlainText('one two'));
		const typed = text();
		const editor = widget.editorEl!;
		assert.ok(editor.isConnected);
		editor.focus();
		assert.strictEqual(runKnoxEditCommand('undo', editor), true, 'undo is handled by the composer, not the workbench editor');
		assert.strictEqual(text(), empty);
		assert.strictEqual(runKnoxEditCommand('redo', editor), true);
		assert.strictEqual(text(), typed);
	});
	test('NP-13 a page render crash shows message + Retry and keeps the session (no persisted-state wipe)', async () => {
		const { widget, store } = await mount();
		const history: IKnoxGuiHistoryItem[] = [{ id: 'u', role: 'user', content: 'keep me' }];
		store.patch({ sessionId: 'keep-session', history });
		const original = widget.renderChat;
		let broken = true;
		widget.renderChat = function (this: KnoxGuiWidget, ...args: Parameters<KnoxGuiWidget['renderChat']>) {
			if (broken) {
				throw new Error('boom');
			}
			return original.apply(this, args);
		};
		widget.render();
		const fallback = widget.root.querySelector('[data-testid="knox-gui-error-boundary"]');
		assert.ok(fallback);
		assert.ok(fallback.textContent?.includes('boom'));
		const retry = fallback.querySelector<HTMLButtonElement>('[data-testid="knox-gui-error-retry"]');
		assert.ok(retry, 'Retry, not the session-wiping Knox button');
		assert.strictEqual(store.state.sessionId, 'keep-session');
		broken = false;
		retry.click();
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-error-boundary"]'), null);
		assert.strictEqual(store.state.sessionId, 'keep-session');
		assert.strictEqual(store.state.history.length, 1);
	});
	test('NP-19 the response restore button is disabled and spins only for the checkpoint being restored', async () => {
		const { widget, store } = await mount();
		store.patch({
			isStreaming: false,
			history: [
				{ id: 'u', role: 'user', content: 'go' },
				{ id: 'a', role: 'assistant', content: 'done', checkpointId: 'cp12345678' },
				{ id: 'u2', role: 'user', content: 'more' },
				{ id: 'b', role: 'assistant', content: 'again', checkpointId: 'cpabcdef00' },
			],
		});
		const first = () => widget.root.querySelector<HTMLButtonElement>('[data-testid="checkpoint-restore-button-1"]')!;
		const second = () => widget.root.querySelector<HTMLButtonElement>('[data-testid="checkpoint-restore-button-3"]')!;
		assert.strictEqual(first().disabled, false);
		store.patch({ checkpointRestoring: true, checkpointRestoringId: 'cp12345678' });
		assert.strictEqual(first().disabled, true);
		assert.ok(first().classList.contains('knox-gui-restoring'));
		assert.strictEqual(first().getAttribute('aria-label'), 'Restoring');
		assert.strictEqual(second().disabled, false, 'other rows are unaffected');
		store.patch({ checkpointRestoring: false, checkpointRestoringId: undefined });
		assert.strictEqual(first().disabled, false);
	});
	test('NP-20 a chat-list render crash keeps the large-session banner outside the retry card', async () => {
		const { widget, store } = await mount();
		const original = widget.renderHistoryRow;
		let broken = true;
		widget.renderHistoryRow = function (this: KnoxGuiWidget, ...args: Parameters<KnoxGuiWidget['renderHistoryRow']>) {
			if (broken) {
				throw new Error('row boom');
			}
			return original.apply(this, args);
		};
		store.patch({
			isStreaming: false,
			historyHydrateNotice: 'large',
			history: [{ id: 'u', role: 'user', content: 'hi' }, { id: 'a', role: 'assistant', content: 'yo' }],
		});
		const card = widget.root.querySelector('[data-testid="chat-list-error"]');
		assert.ok(card, 'list replaced by the error card');
		assert.ok(widget.root.querySelector('[data-testid="large-session-banner"]'), 'banner is outside the boundary');
		broken = false;
		card.querySelector<HTMLButtonElement>('button')!.click();
		assert.strictEqual(widget.root.querySelector('[data-testid="chat-list-error"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="large-session-banner"]'));
	});
	test('chat does not show a recipe capture toast; Save / Don\'t save live on Memory → Recipes', async () => {
		const { widget, store } = await mount();
		store.patch({
			memoryRecipeCapture: { captured: true, title: 'Add lint script', status: 'candidate' },
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="recipe-capture-toast"]'), null);
		store.navigate('/memory');
		await timeout(0);
		store.patch({ memoryTab: 'recipes' });
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-last-capture"]')?.textContent?.includes('Add lint script'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipes-refuse"]'));
	});
	test('T5 Recipes tab Preview shows the ask card for a verified recipe', async () => {
		const { widget, store } = await mount();
		store.navigate('/memory');
		await timeout(0);
		store.patch({
			memoryTab: 'recipes',
			memoryRecipes: [{ id: 'rec1', title: 'Add lint script', status: 'verified', scope: 'project', uses: 1, ok: 1, reverted: 0, failedVerify: 0, files: 1, sourceCheckpointIds: [] }],
			recipeSettings: { enabled: true, autoReplay: 'ask', selfImprove: false },
			recipeDecision: {
				mode: 'exact',
				why: '',
				needsConfirmation: true,
				awaitingChoice: true,
				source: 'tab',
				preview: '1 file(s), +1 -0\ncreate    src/lint.js\n\n--- /dev/null\n+++ b/src/lint.js\n+module.exports = {};',
				recipe: { id: 'rec1', title: 'Add lint script', uses: 1, reverts: 0, score: 1 },
			},
		});
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-card"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-body"]')?.classList.contains('knox-gui-memory-md-body'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-card"]')?.querySelector('.rendered-markdown'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-card"]')?.textContent?.includes('src/lint.js'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-apply"]'));
		assert.ok(widget.root.querySelector('[data-testid="memory-recipe-preview-skip"]'));
	});
	test('K-102/MC-90 recipe preview card names latency and is labelled', async () => {
		const { widget, store } = await mount();
		store.patch({
			recipeDecision: {
				mode: 'exact',
				why: '',
				needsConfirmation: true,
				awaitingChoice: true,
				preview: '1 file(s), +1 -0',
				recipe: { id: 'r1', title: 'Add lint script', uses: 1, reverts: 0, score: 1 },
			},
		});
		const card = widget.root.querySelector('[data-testid="recipe-preview-card"]');
		assert.ok(card);
		assert.strictEqual(card.getAttribute('role'), 'group');
		assert.ok(card.getAttribute('aria-labelledby'));
		assert.ok(card.querySelector('.rendered-markdown'));
		assert.ok(widget.root.querySelector('[data-testid="recipe-preview-latency"]')?.textContent);
		assert.ok(widget.root.querySelector('[data-testid="recipe-preview-apply"]'));
		assert.ok(widget.root.querySelector('[data-testid="recipe-preview-skip"]'));
		assert.ok(widget.root.querySelector('[data-testid="recipe-decision-notice"]'));
	});
	test('P6 skipped recipe decision is not shown in chat', async () => {
		const { widget, store } = await mount();
		store.patch({
			recipeDecision: {
				mode: 'generate',
				why: 'no verified recipe matches this task',
				needsConfirmation: false,
			},
		});
		assert.strictEqual(widget.root.querySelector('[data-testid="recipe-decision-skipped"]'), null);
		assert.strictEqual(widget.root.querySelector('[data-testid="recipe-decision-notice"]'), null);
	});
	test('P4 ask card lists extra files unchecked and a compose plan', async () => {
		const { widget, store } = await mount();
		store.patch({
			recipeDecision: {
				mode: 'adapt',
				why: '',
				needsConfirmation: true,
				awaitingChoice: true,
				preview: 'extra',
				recipe: { id: 'r1', title: 'Create Button', uses: 1, reverts: 0, score: 1 },
				files: [
					{ path: 'src/Button.tsx', action: 'modify', included: true },
					{ path: 'src/Extra.ts', action: 'create', included: false, extra: true },
				],
				compose: {
					why: '2 disjoint',
					recipes: [
						{ id: 'r1', title: 'Create Button', paths: ['src/Button.tsx'] },
						{ id: 'r2', title: 'Add test', paths: ['src/Button.test.tsx'] },
					],
				},
			},
		});
		assert.ok(widget.root.querySelector('[data-testid="recipe-compose-plan"]')?.textContent?.includes('Create Button'));
		assert.ok(widget.root.querySelector('[data-testid="recipe-file-fields"]'));
		const extra = widget.root.querySelector('[data-testid="recipe-file-include-1"]') as HTMLInputElement | null;
		assert.ok(extra);
		assert.strictEqual(extra.checked, false);
	});
	test('NP-24 the Memory editor paints no tabs until the saved tab id is read', async () => {
		const { widget, store } = await mount();
		store.patch({ lockedRoute: KnoxGuiRoute.Memory, route: KnoxGuiRoute.Memory, memoryTabHydrated: false });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="knox-gui-memory-tab-overview"]'), null, 'Overview must not flash first');
		store.patch({ memoryTab: 'sessions', memoryTabHydrated: true });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-memory-tab-sessions"].selected'));
	});
	test('background jobs panel keeps the user expand/collapse choice when jobs arrive, and remembers it', async () => {
		const { widget, store } = await mount();
		const controller = widget.controller;
		const jobsPanelOpen = () => widget.root.querySelector('[data-testid="agent-jobs-panel"] .knox-gui-attached-collapse')?.classList.contains('open');
		const sendJob = (id: string) => controller.onHostMessage({
			messageType: 'agent/jobUpdate',
			messageId: `job-${id}`,
			data: { job: { id, title: `cmd ${id}`, status: 'running', kind: 'shell', startedAt: Date.now() } },
		});

		// Original default: expanded.
		assert.strictEqual(store.state.jobsPanelOpen, true);
		sendJob('j1');
		assert.strictEqual(jobsPanelOpen(), true);
		assert.ok(widget.root.querySelector('[data-testid="agent-jobs-toggle"]')?.getAttribute('aria-label'));
		assert.ok(widget.root.querySelector('.knox-gui-jobs-list')?.getAttribute('aria-label'));

		// User collapses; new jobs must not force it open again.
		(widget.root.querySelector('[data-testid="agent-jobs-toggle"]') as HTMLButtonElement).click();
		assert.strictEqual(store.state.jobsPanelOpen, false);
		sendJob('j2');
		controller.onHostMessage({ messageType: 'agent/jobUpdate', messageId: 'jobs-list', data: { jobs: [{ id: 'j1', title: 'a', status: 'running' }, { id: 'j3', title: 'b', status: 'running' }] } });
		assert.strictEqual(store.state.jobsPanelOpen, false);
		assert.strictEqual(jobsPanelOpen(), false);

		// A new session keeps the preference and it is written to storage.
		store.newSession();
		assert.strictEqual(store.state.jobsPanelOpen, false);
		assert.strictEqual(controller.jobsPanelExpanded(), false);

		// User expands again; it stays expanded across further jobs.
		controller.toggleJobsPanel();
		sendJob('j4');
		assert.strictEqual(store.state.jobsPanelOpen, true);
		assert.strictEqual(controller.jobsPanelExpanded(), true);
	});
	test('job title keeps the shell command separate from last-line output', async () => {
		const { widget, store } = await mount();
		store.patch({
			jobsPanelOpen: true,
			backgroundJobs: [{
				id: 'fmt',
				kind: 'shell',
				title: 'cargo fmt --check',
				detail: 'mod game;',
				status: 'exited',
				exitCode: 1,
			}],
		});
		const row = widget.root.querySelector('[data-testid="agent-job-fmt"] .knox-gui-job-title') as HTMLButtonElement;
		assert.ok(row);
		assert.strictEqual(row.getAttribute('aria-label'), 'cargo fmt --check');
		assert.strictEqual(row.querySelector('.knox-gui-job-command')?.textContent, 'cargo fmt --check');
		assert.strictEqual(row.querySelector('.knox-gui-job-detail')?.textContent, 'mod game;');
		assert.ok(row.querySelector('.knox-gui-job-command') !== row.querySelector('.knox-gui-job-detail'));
	});

	test('history rename input does not leak a pending request when the widget unmounts', async () => {
		const { widget, store } = await mount();
		store.patch({
			overlay: 'history',
			sessionId: 'current',
			historySessions: [{ id: 'other', title: 'Other', date: String(Date.now()) }],
		});
		widget.editingHistoryId = 'other';
		widget.render();
		const input = widget.root.querySelector('[data-testid="history-rename"]') as HTMLInputElement;
		assert.ok(input);
		input.value = 'Renamed';
	});

	test('NP-28 code fences never auto-detect a language while the reply streams (CSLD-09)', async () => {
		const { widget } = await mount();
		let guesses = 0;
		const service = widget.languageService as unknown as { guessLanguageIdByFilepathOrFirstLine: () => string | null };
		service.guessLanguageIdByFilepathOrFirstLine = () => {
			guesses++;
			return null;
		};
		const pre = document.createElement('pre');
		widget.paintHighlightedCode(pre, '', 'const x = 1;', undefined, false);
		assert.strictEqual(guesses, 0, 'streaming untagged fence skips auto-detect');
		assert.ok(pre.textContent?.includes('const x = 1;'));
		widget.paintHighlightedCode(pre, '', 'const x = 1;', undefined, true);
		assert.strictEqual(guesses, 1, 'auto-detect runs once after the stream ends');
	});

	test('long chats mount a 25-row window; load-earlier and scroll-to-top reach the start', async () => {
		const { widget, store } = await mount();
		const history: IKnoxGuiHistoryItem[] = Array.from({ length: 80 }, (_, i) => ({
			id: `h-${i}`,
			role: i % 2 === 0 ? 'user' : 'assistant',
			content: `msg-${i}`,
		}));
		store.patch({ history });
		const rows = () => widget.root.querySelectorAll('[data-testid^="history-row-"]');
		assert.strictEqual(rows().length, CHAT_DISPLAY_WINDOW);
		assert.strictEqual(widget.root.querySelector('[data-testid="history-row-0"]'), null);
		assert.ok(widget.root.querySelector('[data-testid="history-row-79"]'));
		const load = widget.root.querySelector('[data-testid="load-earlier-messages"]') as HTMLButtonElement | null;
		assert.ok(load);
		assert.ok(load.textContent?.includes(String(80 - CHAT_DISPLAY_WINDOW)));
		load.click();
		assert.strictEqual(rows().length, CHAT_DISPLAY_WINDOW + CHAT_LOAD_MORE_COUNT);
		assert.ok(widget.root.querySelector('[data-testid="history-row-30"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="history-row-0"]'), null);
		assert.ok(widget.scrollTopBtn);
		assert.strictEqual(widget.scrollTopBtn.disabled, false, 'earlier windows keep scroll-to-top enabled');
		widget.scrollTranscript('top');
		assert.strictEqual(widget.autoScrollEnabled, false);
		assert.ok(widget.displayStart < 80 - CHAT_DISPLAY_WINDOW - CHAT_LOAD_MORE_COUNT, 'scroll-to-top loads another earlier window');
		assert.ok(rows().length > CHAT_DISPLAY_WINDOW + CHAT_LOAD_MORE_COUNT);
		for (let i = 0; i < 16 && widget.displayStart > 0; i++) {
			await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
		}
		assert.strictEqual(widget.displayStart, 0);
		assert.ok(widget.root.querySelector('[data-testid="history-row-0"]'));
		assert.strictEqual(widget.root.querySelector('[data-testid="load-earlier-messages"]'), null);
		widget.syncScrollButtons();
		assert.strictEqual(widget.scrollTopBtn?.disabled, true);
	});

	test('scrolling up pauses follow without rebuilding; reaching the bottom resumes auto-scroll', async () => {
		const { widget, store } = await mount();
		store.patch({
			isStreaming: true,
			history: Array.from({ length: 8 }, (_, i) => ({
				id: `s-${i}`,
				role: i % 2 === 0 ? 'user' as const : 'assistant' as const,
				content: `msg-${i}`,
			})),
		});
		const body = widget.bodyEl!;
		body.style.height = '400px';
		body.style.overflow = 'auto';
		const content = body.querySelector('[data-testid="chat-scroll-content"]') as HTMLElement;
		content.style.minHeight = '2000px';
		void body.offsetHeight;
		const bottom = Math.max(0, body.scrollHeight - body.clientHeight);
		widget.lastScrollTop = bottom;
		widget.lastScrollHeight = body.scrollHeight;
		widget.savedScrollTop = bottom;
		widget.autoScrollEnabled = true;
		body.scrollTop = bottom;
		const list = widget.root.querySelector('[data-testid="chat-virtual-list"]');
		assert.ok(list);
		const pausedTop = Math.max(0, bottom - 800);
		body.scrollTop = pausedTop;
		body.dispatchEvent(new Event('scroll'));
		assert.strictEqual(widget.autoScrollEnabled, false);
		assert.strictEqual(widget.root.querySelector('[data-testid="chat-virtual-list"]'), list, 'pause must not tear down the scroller');
		const heldTop = body.scrollTop;
		content.style.minHeight = '2400px';
		void body.offsetHeight;
		body.dispatchEvent(new Event('scroll'));
		assert.strictEqual(widget.autoScrollEnabled, false, 'content growth while paused must not re-follow');
		assert.strictEqual(body.scrollTop, heldTop);
		widget.userScrolling = false;
		body.scrollTop = heldTop + 18;
		body.dispatchEvent(new Event('scroll'));
		assert.strictEqual(widget.autoScrollEnabled, false);
		assert.strictEqual(body.scrollTop, heldTop, 'paused view must stay put while the model is still generating');
		widget.userScrolling = true;
		widget.pointerHeld = false;
		widget.lastUserScrollAt = 0;
		body.scrollTop = heldTop + 24;
		body.dispatchEvent(new Event('scroll'));
		assert.strictEqual(body.scrollTop, heldTop, 'a stale scroll lock must not let generation keep dragging the thinking view');
		widget.autoScrollEnabled = true;
		widget.lastScrollTop = body.scrollHeight - body.clientHeight;
		widget.lastScrollHeight = body.scrollHeight;
		widget.savedScrollTop = widget.lastScrollTop;
		body.scrollTop = widget.lastScrollTop;
		body.dispatchEvent(new WheelEvent('wheel', { deltaY: -40, bubbles: true }));
		assert.strictEqual(widget.autoScrollEnabled, false, 'wheel up must pause follow before stick can fight');
		body.scrollTop = body.scrollHeight;
		body.dispatchEvent(new Event('scroll'));
		assert.strictEqual(widget.autoScrollEnabled, true, 'reaching the bottom resumes stick-to-latest');
		assert.strictEqual(widget.root.querySelector('[data-testid="chat-virtual-list"]'), list);
		widget.scrollTranscript('bottom');
		assert.strictEqual(widget.autoScrollEnabled, true);
	});
});
