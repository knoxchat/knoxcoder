/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { timeout } from '../../../../base/common/async.js';
import { Emitter } from '../../../../base/common/event.js';
import { mock } from '../../../../base/test/common/mock.js';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';
import { renderMarkdown } from '../../../../base/browser/markdownRenderer.js';
import { IMarkdownString } from '../../../../base/common/htmlContent.js';
import { ILanguageService } from '../../../../editor/common/languages/language.js';
import { IModelService } from '../../../../editor/common/services/model.js';
import { IHoverService } from '../../../../platform/hover/browser/hover.js';
import { IMarkdownRendererService } from '../../../../platform/markdown/browser/markdownRenderer.js';
import { IOpenerService } from '../../../../platform/opener/common/opener.js';
import { ICommandService } from '../../../../platform/commands/common/commands.js';
import { InMemoryStorageService } from '../../../../platform/storage/common/storage.js';
import { IKnoxGuiMessage, KnoxGuiRoute } from '../common/knoxGuiProtocol.js';
import { IKnoxService } from '../common/knoxService.js';
import { IKnoxGuiHistoryItem } from '../common/knoxGuiState.js';
import { IKnoxOrgBoard, IKnoxOrgTicketDetail, ORG_BOARD_COLUMNS } from '../common/knoxGuiOrg.js';
import { IKnoxOrgConfig } from '../common/knoxGuiOrgSettings.js';
import { KnoxGuiController } from './knoxGuiController.js';
import { KnoxGuiMessenger } from './knoxGuiMessenger.js';
import { KnoxGuiStore } from './knoxGuiStore.js';
import { KnoxGuiWidget } from './gui/knoxGuiWidget.js';

const T = 1_764_000_000_000;

function board(over: Partial<IKnoxOrgBoard> = {}): IKnoxOrgBoard {
	return {
		enabled: true,
		ok: true,
		preset: 'standard',
		warnings: [],
		paused: false,
		columns: [...ORG_BOARD_COLUMNS],
		teams: [{ id: 'core', name: 'Core', lead: 'tech-lead' }],
		cards: [
			{ id: 'KX-1', title: 'Add --verbose flag', type: 'feature', state: 'in_review', column: 'in_review', priority: 'P1', risk: 'L1', estimate: 2, assignee: 'engineer-1', team: 'core', epicId: 'EP-1', budget: { usedTokens: 8_000, allowanceTokens: 10_000 }, oracle: 'pass', acMet: 1, acTotal: 2, updatedAt: T },
			{ id: 'KX-2', title: 'Docs', type: 'docs', state: 'blocked', column: 'triaged', priority: 'P3', risk: 'L0', budget: { usedTokens: 0 }, oracle: 'none', acMet: 0, acTotal: 1, flag: 'blocked', updatedAt: T },
		],
		seats: [
			{ id: 'head-of-engineering', role: 'head-of-engineering', tier: 'top', holder: 'agent', status: 'idle', onDemand: false, background: false },
			{ id: 'engineer-1', role: 'engineer', team: 'core', tier: 'mid', holder: 'agent', status: 'working', ticketId: 'KX-1', onDemand: false, background: false },
		],
		epics: [{ id: 'EP-1', title: 'Flag', state: 'open', budget: { usedTokens: 8_000 }, tickets: 2, done: 0 }],
		inbox: [{ id: 'DR-1', kind: 'decision', title: 'Which flag name?', from: 'engineering-manager', options: [{ id: 'a', label: '--verbose' }, { id: 'b', label: '-v' }], recommendation: 'a', blocking: ['KX-2'], createdAt: T }],
		seq: 7,
		...over,
	};
}

function detail(): IKnoxOrgTicketDetail {
	return {
		kind: 'ticket',
		ticket: { id: 'KX-1', title: 'Add --verbose flag', type: 'feature', state: 'landed', priority: 'P1', risk: 'L1', estimate: 2, assignee: 'engineer-1', reporter: 'product-manager', epicId: 'EP-1', description: 'Print more.', scope: ['src/cli/**'], deps: [], acceptance: [{ id: 'ac-1', text: 'flag works', met: true, evidence: 'test cli.test.ts: pass' }, { id: 'ac-2', text: 'docs', met: false }], createdAt: T, updatedAt: T },
		ceoTransitions: ['cancelled'],
		timeline: [{ seq: 1, at: T, actor: 'product-manager', kind: 'ticket', id: 'KX-1', op: 'put', reason: 'created' }],
		changeRequest: { id: 'CR-1', author: 'engineer-1', branch: 'knox/kx-1-flag', state: 'landed', headDiffHash: 'a'.repeat(64), diffstat: { 'src/cli/main.ts': { added: 1, removed: 0 } }, oracles: [{ kind: 'build', passed: true, command: 'npm test' }], patch: 'diff --git a/src/cli/main.ts b/src/cli/main.ts\n--- a/src/cli/main.ts\n+++ b/src/cli/main.ts\n@@ -1 +1,2 @@\n const a = 1;\n+const verbose = true;\n' },
		reviews: [{ id: 'RV-1', reviewer: 'tech-lead', verdict: 'request_changes', current: false, findings: [{ file: 'src/cli/main.ts', line: 2, severity: 'major', message: 'name it verbose' }], createdAt: T }],
		testReports: [{ id: 'TR-1', seat: 'qa', current: true, runs: [{ command: 'npm test', passed: true }], newTests: ['src/cli/main.test.ts'], createdAt: T }],
		ledger: [{ id: 'LG-1', seat: 'engineer-1', ticketId: 'KX-1', model: 'm', tokensIn: 100, tokensOut: 50, wallMs: 1000, steps: 3, oracle: 'pass', at: T }],
		handoffs: [],
		memos: [],
	};
}

const INTERACTIVE = 'button, [role="button"], [role="tab"], input, textarea, select';

function accessibleName(el: HTMLElement): string {
	const id = el.getAttribute('id');
	const forLabel = id ? document.querySelector(`label[for="${id}"]`)?.textContent?.trim() : undefined;
	return (forLabel || el.getAttribute('aria-label') || el.getAttribute('title') || el.getAttribute('placeholder') || el.textContent || '').replace(/\s+/g, ' ').trim();
}

suite('Knox Department view (ORG-041 – ORG-048)', () => {
	const disposables = ensureNoDisposablesAreLeakedInTestSuite();

	async function mount(respond: (message: IKnoxGuiMessage) => unknown): Promise<{ widget: KnoxGuiWidget; store: KnoxGuiStore; posted: IKnoxGuiMessage[]; commands: unknown[][] }> {
		const posted: IKnoxGuiMessage[] = [];
		const incoming = disposables.add(new Emitter<IKnoxGuiMessage>());
		const knoxService = new class extends mock<IKnoxService>() {
			override onDidReceiveGuiMessage = incoming.event;
			override async openChat(): Promise<void> { }
			override notifyGuiMessage(): void { }
			override async guiPost(message: IKnoxGuiMessage): Promise<void> {
				posted.push(message);
				const content = respond(message);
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
		const commands: unknown[][] = [];
		const commandService = new class extends mock<ICommandService>() {
			override executeCommand(...args: unknown[]): Promise<undefined> {
				commands.push(args);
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
			override getLanguageIdByLanguageName(): string | null { return null; }
			override isRegisteredLanguageId(): boolean { return false; }
			override requestBasicLanguageFeatures(): void { }
			override guessLanguageIdByFilepathOrFirstLine(): string | null { return null; }
		};
		const markdownRendererService = new class extends mock<IMarkdownRendererService>() {
			override render(markdown: IMarkdownString, options?: import('../../../../base/browser/markdownRenderer.js').MarkdownRenderOptions, target?: HTMLElement) {
				return renderMarkdown(markdown, options, target);
			}
			override setDefaultCodeBlockRenderer(): void { }
		};
		const widget = disposables.add(new KnoxGuiWidget(parent, controller, openerService, hoverService, languageService, { getModel: () => null } as unknown as IModelService, markdownRendererService));
		disposables.add({ dispose: () => parent.remove() });
		return { widget, store, posted, commands };
	}

	async function department(respond: (message: IKnoxGuiMessage) => unknown = () => undefined) {
		const m = await mount(message => {
			if (message.messageType === 'org/board') {
				return board();
			}
			return respond(message);
		});
		m.store.lockView(KnoxGuiRoute.Department);
		for (let i = 0; i < 20 && !m.store.state.orgBoard; i++) {
			await timeout(0);
		}
		return m;
	}

	test('ORG-041: the board renders swimlanes by team and cards with seat, risk, budget, and oracle', async () => {
		const { widget, store } = await department();
		assert.strictEqual(store.state.route, KnoxGuiRoute.Department);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-department"]'));
		assert.strictEqual(widget.root.querySelector('.knox-gui-input'), null, 'dedicated editor has no composer');
		const lanes = [...widget.root.querySelectorAll('[data-testid="knox-gui-org-lane"]')].map(l => l.getAttribute('data-team'));
		assert.deepStrictEqual(lanes, ['core', '']);
		const card = widget.root.querySelector('[data-ticket="KX-1"]') as HTMLElement;
		assert.ok(card.closest('[data-column="in_review"]'));
		const label = card.getAttribute('aria-label') ?? '';
		for (const part of ['KX-1', 'engineer-1', '80%', '1 of 2']) {
			assert.ok(label.includes(part), `card label has ${part}: ${label}`);
		}
		assert.strictEqual(card.getAttribute('role'), 'button');
		assert.ok(card.querySelector('[data-testid="knox-gui-org-card-oracle"]')?.classList.contains('is-pass'));
		assert.ok(widget.root.querySelector('[data-ticket="KX-2"]')?.closest('[data-column="triaged"]'));
	});

	test('ORG-041: the disabled state explains the setting and shows no board', async () => {
		const m = await mount(message => message.messageType === 'org/board' ? { enabled: false, ok: false } : undefined);
		m.store.lockView(KnoxGuiRoute.Department);
		for (let i = 0; i < 20 && !m.store.state.orgBoard; i++) {
			await timeout(0);
		}
		assert.ok(m.widget.root.querySelector('[data-testid="knox-gui-org-disabled"]'));
		assert.strictEqual(m.widget.root.querySelector('[data-testid="knox-gui-org-board"]'), null);
	});

	test('ORG-160: the header continues interrupted work, and shows core\'s refusal; nothing to continue or paused hides it', async () => {
		const { widget, store, posted } = await department(message => message.messageType === 'org/action' ? { ok: false, error: 'Nothing is waiting to continue.' } : undefined);
		const find = () => widget.root.querySelector('[data-testid="knox-gui-org-continue"]') as HTMLButtonElement | null;
		assert.ok(accessibleName(find()!));
		find()!.click();
		await timeout(0);
		await timeout(0);
		assert.deepStrictEqual(posted.filter(m => m.messageType === 'org/action').map(m => m.data), [{ action: 'continue' }]);
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-org-action-error"]')?.textContent?.includes('Nothing is waiting'));
		const base = board();
		store.patch({ orgBoard: { ...base, paused: true } });
		assert.strictEqual(find(), null, 'paused: Resume is the way on');
		store.patch({ orgBoard: { ...base, epics: base.epics.map(e => ({ ...e, state: 'done' })) } });
		assert.strictEqual(find(), null, 'no open epic and no ready ticket');
		store.patch({ orgBoard: { ...base, epics: [], cards: [{ ...base.cards[1], state: 'ready', column: 'ready', flag: undefined }] } });
		assert.ok(find(), 'a ready ticket outside an epic');
	});

	test('ORG-042: the org chart lists seats with status and the current ticket', async () => {
		const { widget, store } = await department();
		store.patch({ orgTab: 'chart' });
		const seat = widget.root.querySelector('[data-seat="engineer-1"]') as HTMLElement;
		assert.ok(seat.classList.contains('is-working'));
		assert.ok((seat.getAttribute('aria-label') ?? '').includes('KX-1'));
	});

	test('ORG-043: answering a decision from the inbox posts one org/action and refreshes the board', async () => {
		const { widget, store, posted } = await department(message => message.messageType === 'org/action' ? { ok: true, changed: ['DR-1'] } : undefined);
		store.patch({ orgTab: 'inbox' });
		const options = [...widget.root.querySelectorAll('[data-testid="knox-gui-org-decision-option"]')] as HTMLButtonElement[];
		assert.deepStrictEqual(options.map(o => o.getAttribute('data-option')), ['a', 'b']);
		assert.ok(options[0].textContent?.includes('recommended'));
		const boardsBefore = posted.filter(m => m.messageType === 'org/board').length;
		options[1].click();
		await timeout(0);
		await timeout(0);
		const actions = posted.filter(m => m.messageType === 'org/action');
		assert.strictEqual(actions.length, 1);
		assert.deepStrictEqual(actions[0].data, { action: 'answerDecision', id: 'DR-1', optionId: 'b' });
		assert.ok(posted.filter(m => m.messageType === 'org/board').length > boardsBefore, 'board reloads after an action');
		assert.strictEqual(store.state.orgActionError, undefined);
	});

	test('ORG-043: a guard refusal shows as an alert banner', async () => {
		const { widget, store } = await department(message => message.messageType === 'org/action' ? { ok: false, error: 'ceo cannot move a ticket in_review → approved', changed: [] } : undefined);
		await widget.controller.runOrgAction({ action: 'transition', ticketId: 'KX-1', to: 'approved' });
		assert.ok(store.state.orgActionError?.includes('in_review'));
		const banner = widget.root.querySelector('[data-testid="knox-gui-org-action-error"]');
		assert.strictEqual(banner?.getAttribute('role'), 'alert');
	});

	test('ORG-145: a review item for a person in a seat posts submitReview bound to the head; request changes needs a reason', async () => {
		const hash = 'b'.repeat(64);
		const m = await mount(message => {
			if (message.messageType === 'org/board') {
				return board({ inbox: [{ id: 'CR-1', kind: 'review', title: 'Review KX-1', from: 'engineer-1', blocking: ['KX-1'], deadline: T + 86_400_000, createdAt: T, seat: 'tech-lead', changeRequestId: 'CR-1', diffHash: hash }] });
			}
			return message.messageType === 'org/action' ? { ok: true, changed: ['CR-1'] } : undefined;
		});
		m.store.lockView(KnoxGuiRoute.Department);
		for (let i = 0; i < 20 && !m.store.state.orgBoard; i++) {
			await timeout(0);
		}
		m.store.patch({ orgTab: 'inbox' });
		const item = m.widget.root.querySelector('[data-testid="knox-gui-org-inbox-item"][data-id="CR-1"]') as HTMLElement;
		assert.ok(item, 'review item renders');
		const approve = item.querySelector('[data-testid="knox-gui-org-review-approve"]') as HTMLButtonElement;
		assert.ok(approve.textContent?.includes('tech-lead'), `approve names the seat: ${approve.textContent}`);
		const input = item.querySelector('[data-testid="knox-gui-org-review-text"]') as HTMLInputElement;
		assert.ok(input.getAttribute('aria-label'), 'reason field has a name');

		const form = input.closest('form') as HTMLFormElement;
		form.dispatchEvent(new Event('submit', { cancelable: true }));
		await timeout(0);
		assert.strictEqual(m.posted.filter(p => p.messageType === 'org/action').length, 0, 'an empty reason posts nothing');

		approve.click();
		for (let i = 0; i < 20 && (m.store.state.orgActionBusy || m.posted.filter(p => p.messageType === 'org/action').length === 0); i++) {
			await timeout(0);
		}
		await timeout(0);
		const fresh = m.widget.root.querySelector('[data-testid="knox-gui-org-review-text"]') as HTMLInputElement;
		fresh.value = '  null check missing  ';
		(fresh.closest('form') as HTMLFormElement).dispatchEvent(new Event('submit', { cancelable: true }));
		for (let i = 0; i < 20 && m.posted.filter(p => p.messageType === 'org/action').length < 2; i++) {
			await timeout(0);
		}
		const actions = m.posted.filter(p => p.messageType === 'org/action').map(p => p.data as Record<string, unknown>);
		assert.strictEqual(actions.length, 2);
		for (const a of actions) {
			assert.deepStrictEqual([a.action, a.seat, a.changeRequestId, a.diffHash], ['submitReview', 'tech-lead', 'CR-1', hash]);
		}
		assert.deepStrictEqual([actions[0].verdict, actions[0].summary], ['approve', undefined]);
		assert.deepStrictEqual([actions[1].verdict, actions[1].summary], ['request_changes', 'null check missing']);
	});

	test('ORG-044: ticket detail shows criteria, diff, inline findings, stale reviews, tests, and only guarded moves', async () => {
		const { widget, store, posted } = await department(message => {
			if (message.messageType === 'org/artifact') {
				return detail();
			}
			if (message.messageType === 'org/action') {
				return { ok: true, changed: ['KX-1'] };
			}
			return undefined;
		});
		(widget.root.querySelector('[data-ticket="KX-1"]') as HTMLElement).click();
		for (let i = 0; i < 20 && !store.state.orgDetail; i++) {
			await timeout(0);
		}
		const drawer = widget.root.querySelector('[data-testid="knox-gui-org-detail"]') as HTMLElement;
		assert.ok(drawer);
		assert.strictEqual(drawer.querySelectorAll('[data-testid="knox-gui-org-ac-item"]').length, 2);
		assert.ok(drawer.textContent?.includes('test cli.test.ts: pass'));
		assert.ok(drawer.querySelector('[data-testid="knox-gui-org-diff"] .is-add'));
		assert.ok(drawer.querySelector('[data-testid="knox-gui-org-inline-finding"]'));
		assert.ok(drawer.querySelector('[data-testid="knox-gui-org-review"]')?.classList.contains('is-stale'));
		assert.ok(drawer.querySelector('[data-testid="knox-gui-org-move-cancelled"]'));
		assert.strictEqual(drawer.querySelector('[data-testid="knox-gui-org-move-done"]'), null, 'no move core did not offer');
		(drawer.querySelector('[data-testid="knox-gui-org-accept"]') as HTMLButtonElement).click();
		await timeout(0);
		assert.deepStrictEqual(posted.filter(m => m.messageType === 'org/action').map(m => m.data), [{ action: 'accept', ticketId: 'KX-1' }]);
		(widget.root.querySelector('[data-testid="knox-gui-org-detail-close"]') as HTMLButtonElement).click();
		assert.strictEqual(store.state.orgSelectedId, undefined);
	});

	test('ORG-194: the ticket history lists rounds and the landing, and shows the diff between two rounds', async () => {
		const asked: unknown[] = [];
		const { widget, store } = await department(message => {
			switch (message.messageType) {
				case 'org/artifact':
					return {
						...detail(),
						history: {
							rounds: [{ n: 1, at: T, seat: 'engineer-1', files: 1, passed: false, reviews: [] }, { n: 2, at: T, seat: 'engineer-1', files: 2, passed: true, attempt: 2, reviews: ['RV-1 approve'] }, { bad: true }],
							landing: { changeRequestId: 'CR-1', checkpointId: 'cp_1', at: T, status: 'reverted', reason: 'reverted by INC-1', cited: 1, learned: 2, recipe: 'captured' },
						},
					};
				case 'org/ticketDiff':
					asked.push(message.data);
					return { diff: '+second\n' };
				default:
					return undefined;
			}
		});
		await widget.controller.openOrgArtifact('KX-1');
		const q = (id: string) => widget.root.querySelector(`[data-testid="${id}"]`) as HTMLElement | null;
		assert.strictEqual(widget.root.querySelectorAll('[data-testid="knox-gui-org-round"]').length, 2);
		assert.ok(q('knox-gui-org-landing')?.textContent?.includes('Reverted'));
		assert.ok(q('knox-gui-org-history')?.textContent?.includes('reverted by INC-1'));
		assert.strictEqual(q('knox-gui-org-round-diff'), null);
		q('knox-gui-org-diff-1-2')!.click();
		for (let i = 0; i < 20 && store.state.orgTicketDiff?.diff === undefined; i++) {
			await timeout(0);
		}
		assert.deepStrictEqual(asked, [{ ticketId: 'KX-1', from: 1, to: 2 }]);
		assert.ok(q('knox-gui-org-round-diff')?.textContent?.includes('+second'));
		widget.controller.closeOrgArtifact();
		assert.strictEqual(store.state.orgTicketDiff, undefined);
	});

	test('ORG-047: the ledger tab renders totals and groups', async () => {
		const { widget, store } = await department(message => message.messageType === 'org/ledger' ? {
			total: { key: 'total', tokensIn: 1000, tokensOut: 500, costUsd: 0.25, wallMs: 60_000, steps: 9, sessions: 3, redOracles: 1 },
			byEpic: [{ key: 'EP-1', tokensIn: 1000, tokensOut: 500, wallMs: 1, steps: 9, sessions: 3, redOracles: 1 }],
			bySeat: [{ key: 'engineer-1', tokensIn: 1000, tokensOut: 500, wallMs: 1, steps: 9, sessions: 3, redOracles: 1 }],
			byModel: [{ key: 'm', tokensIn: 1000, tokensOut: 500, wallMs: 1, steps: 9, sessions: 3, redOracles: 1 }],
			recent: [],
		} : undefined);
		widget.controller.setOrgTab('ledger');
		for (let i = 0; i < 20 && !store.state.orgLedger; i++) {
			await timeout(0);
		}
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-org-ledger-total"]')?.textContent?.includes('$0.25'));
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-org-ledger-by-seat"]')?.textContent?.includes('engineer-1'));
	});

	test('ORG-048 / K-102: tabs follow the tabs pattern and every control has a name', async () => {
		const { widget, store } = await department(message => message.messageType === 'org/artifact' ? detail() : undefined);
		const tabs = [...widget.root.querySelectorAll('[role="tab"]')] as HTMLElement[];
		assert.strictEqual(tabs.length, 4);
		assert.deepStrictEqual(tabs.map(t => t.getAttribute('aria-selected')), ['true', 'false', 'false', 'false']);
		assert.ok(widget.root.querySelector('[role="tabpanel"]')?.getAttribute('aria-labelledby'));
		await widget.controller.openOrgArtifact('KX-1');
		for (const tab of ['board', 'chart', 'inbox', 'ledger'] as const) {
			store.patch({ orgTab: tab });
			const unnamed = ([...widget.root.querySelectorAll(INTERACTIVE)] as HTMLElement[]).filter(el => !accessibleName(el));
			assert.deepStrictEqual(unnamed.map(el => el.outerHTML.slice(0, 120)), [], `${tab}: every control has an accessible name`);
		}
		// Arrow keys move from the selected tab, and the loop above ends on the last one.
		store.patch({ orgTab: 'board' });
		(widget.root.querySelector('[data-testid="knox-gui-org-tab-board"]') as HTMLElement).dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
		assert.strictEqual(store.state.orgTab, 'chart');
	});

	test('ORG-048: zh strings render the board', async () => {
		const { widget, store } = await department();
		store.patch({ language: 'zh' });
		assert.ok(widget.root.querySelector('[data-testid="knox-gui-org-tab-board"]')?.textContent?.includes('看板'));
	});

	test('ORG-045: Department mode routes a send to org/run and L0 falls back to a normal turn', async () => {
		const runs: unknown[] = [];
		const { store, widget, posted } = await mount(message => {
			if (message.messageType === 'org/board') {
				return board();
			}
			if (message.messageType === 'org/run') {
				runs.push(message.data);
				return { kind: 'started', runId: 'r1', level: 'L2', reasons: [] };
			}
			return undefined;
		});
		store.patch({ departmentMode: true, orgBoard: board() });
		store.setInput('Build a plugin system');
		await widget.controller.submit();
		assert.strictEqual(runs.length, 1);
		assert.strictEqual((runs[0] as { message: string }).message, 'Build a plugin system');
		const last = store.state.history.at(-1);
		assert.strictEqual(last?.role, 'assistant');
		assert.ok(String(last?.content).includes('L2'));
		assert.ok(!posted.some(m => m.messageType === 'knox/runChatTurn'), 'no single-agent turn for an epic');
	});

	test('ORG-045: ticket ids in a reply link to the Department editor', async () => {
		const { store, widget, commands } = await mount(message => message.messageType === 'org/board' ? board() : undefined);
		store.patch({ orgBoard: board(), history: [{ id: 'u', role: 'user', content: 'go' }, { id: 'a', role: 'assistant', content: 'Filed KX-1 and KX-2.' }] as IKnoxGuiHistoryItem[] });
		const link = widget.root.querySelector('[data-testid="knox-gui-org-ticket-links"] button') as HTMLButtonElement | null;
		assert.ok(link);
		link!.click();
		assert.deepStrictEqual(commands.at(-1), ['workbench.action.knox.openDepartment', 'KX-1']);
	});

	test('ORG-046: seat jobs render in the jobs panel', async () => {
		const { store, widget } = await mount(() => undefined);
		store.patch({ jobsPanelOpen: true, backgroundJobs: [{ id: 'seat:r1:engineer-1:1', kind: 'seat', title: 'engineer-1: KX-1 change', status: 'running', startedAt: Date.now() }] });
		assert.ok(widget.root.querySelector('[data-testid="agent-job-seat:r1:engineer-1:1"]'));
		assert.ok(widget.root.querySelector('[data-testid="agent-job-kill-seat:r1:engineer-1:1"]'));
	});

	// Settings → Department (ORG-170)

	function orgConfig(over: Partial<IKnoxOrgConfig> = {}): IKnoxOrgConfig {
		return {
			workspace: '/w',
			file: { path: '.knoxcoder/org/org.yaml', uri: 'file:///w/.knoxcoder/org/org.yaml', exists: true, hash: 'h1' },
			errors: [],
			warnings: [],
			preset: 'standard',
			headcount: { seatsInFlight: 3, worktrees: 6, background: 2 },
			headcountCaps: { seatsInFlight: 8, worktrees: 32, background: 2 },
			epicTokens: 2_000_000,
			worktree: { link: ['.venv'], linkDependencies: true },
			riskyPaths: ['src/billing/**'],
			builtinRiskyPaths: ['.github/**'],
			dependencies: { allowLicenses: [], denyLicenses: [], builtinAllow: ['MIT'], builtinDeny: ['AGPL-*'], auditNpm: false, auditCargo: true },
			models: { low: [], mid: [], top: [], pins: {} },
			teamsFromFile: true,
			teams: [{ id: 'core', name: 'Core', lead: 'tech-lead', owns: ['**'] }],
			seatsFromFile: false,
			seats: [
				{ id: 'tech-lead', charter: 'tech-lead', team: 'core', holder: 'agent', onDemand: false, background: false },
				{ id: 'engineer', charter: 'engineer', team: 'core', holder: 'agent', onDemand: false, background: false, count: 2 },
			],
			charters: [
				{ name: 'engineer', description: 'Builds', role: 'engineer', tier: 'mid', readonly: false, authority: ['code.write'], origin: 'builtin', candidate: false, uri: 'file:///x/engineer.md', seats: ['engineer-1', 'engineer-2'] },
				{ name: 'tech-lead', description: 'Reviews', role: 'tech-lead', tier: 'top', readonly: true, authority: ['pr.approve'], origin: 'workspace', candidate: true, uri: 'file:///w/tech-lead.md', seats: ['tech-lead'] },
			],
			paths: { rolesDir: '.knoxcoder/org/roles', globalRolesDir: '/g/org/roles', adrDir: '.knoxcoder/org/adr', stateDir: '/g/org/p' },
			...over,
		};
	}

	async function departmentSettings(options: { config?: Partial<IKnoxOrgConfig>; enabled?: boolean; respond?: (message: IKnoxGuiMessage) => unknown } = {}) {
		let enabled = options.enabled ?? true;
		const m = await mount(message => {
			const own = options.respond?.(message);
			if (own !== undefined) {
				return own;
			}
			switch (message.messageType) {
				case 'knox/orgSettings':
					return { enabled, preset: 'auto', gitHosted: false, recipeReplay: false, verifyCommand: 'npm test' };
				case 'knox/orgSettingsSet': {
					const patch = message.data as { enabled?: boolean };
					enabled = patch.enabled ?? enabled;
					return { enabled, preset: 'auto', gitHosted: false, recipeReplay: false, verifyCommand: 'npm test', ...patch };
				}
				case 'org/board':
					return board({ enabled, ok: enabled });
				case 'org/config':
					return orgConfig(options.config);
				case 'org/insights':
					return { scorecards: [{ seat: 'engineer-1', role: 'engineer', tickets: 2, sessions: 3, firstPass: { k: 1, n: 2 }, redOracle: { k: 0, n: 0 }, reopen: { k: 0, n: 2 }, reverts: 0, bounces: 1, tokens: 1_000 }], roadmap: { id: 'RM-1', title: 'Q', goal: 'Ship it', start: T, end: T, spentTokens: 5, items: [{ id: 'i1', title: 'First', milestone: 'M1', state: 'planned' }] } };
				default:
					return undefined;
			}
		});
		m.store.lockView(KnoxGuiRoute.Config);
		const find = (id: string) => m.widget.root.querySelector(`[data-testid="${id}"]`) as HTMLElement | null;
		find('knox-gui-settings-tab-department')?.click();
		for (let i = 0; i < 20 && !m.store.state.orgConfig; i++) {
			await timeout(0);
		}
		const sent = (type: string) => m.posted.filter(p => p.messageType === type).map(p => p.data);
		const type = (id: string, value: string, change = true) => {
			const input = find(id) as HTMLInputElement;
			input.value = value;
			input.dispatchEvent(new Event('input'));
			if (change) {
				input.dispatchEvent(new Event('change'));
			}
		};
		return { ...m, find, sent, type };
	}

	test('ORG-170: the Department tab is below Rules and shows every section', async () => {
		const { widget, find } = await departmentSettings();
		const tabs = [...widget.root.querySelectorAll('[data-testid="knox-gui-settings-nav"] [role="tab"]')].map(e => e.getAttribute('data-testid'));
		assert.deepStrictEqual(tabs.slice(-2), ['knox-gui-settings-tab-rules', 'knox-gui-settings-tab-department']);
		for (const id of ['general', 'actions', 'limits', 'checkouts', 'risk', 'models', 'teams', 'seats', 'roles', 'roadmap', 'scorecards', 'files']) {
			assert.ok(find(`knox-gui-org-set-${id}`), id);
		}
		assert.ok(find('knox-gui-org-set-roadmap')?.textContent?.includes('Ship it'));
		assert.ok(find('knox-gui-org-set-scorecards')?.textContent?.includes('1/2 (50%)'));
		for (const node of widget.root.querySelectorAll<HTMLElement>(`[data-testid="knox-gui-org-settings"] :is(${INTERACTIVE}, [role="switch"])`)) {
			assert.ok(accessibleName(node), node.outerHTML);
		}
	});

	test('ORG-170: turning the Department on and off goes to the host settings and gates the actions', async () => {
		const { find, sent } = await departmentSettings({ enabled: false });
		assert.strictEqual((find('knox-gui-org-set-goal') as HTMLButtonElement).disabled, true);
		assert.strictEqual((find('knox-gui-org-set-bundle-import') as HTMLButtonElement).disabled, false);
		find('knox-gui-org-set-enabled')?.click();
		await timeout(5);
		assert.deepStrictEqual(sent('knox/orgSettingsSet'), [{ enabled: true }]);
		assert.strictEqual(find('knox-gui-org-set-enabled')?.getAttribute('aria-checked'), 'true');
		assert.strictEqual((find('knox-gui-org-set-goal') as HTMLButtonElement).disabled, false);
	});

	test('ORG-170: actions run the palette commands; pause is a CEO action', async () => {
		const { find, sent, commands } = await departmentSettings({ respond: m => m.messageType === 'org/action' ? { ok: true, changed: [] } : undefined });
		for (const id of ['open', 'goal', 'prd', 'continue', 'stand-down', 'bundle-export', 'bundle-import']) {
			find(`knox-gui-org-set-${id}`)?.click();
			await timeout(5);
		}
		assert.deepStrictEqual(commands.map(c => c[0]), ['workbench.action.knox.openDepartment', 'knox.org.setGoal', 'knox.org.buildFromPrd', 'knox.org.continue', 'knox.org.standDown', 'knox.team.export', 'knox.team.import']);
		find('knox-gui-org-set-pause')?.click();
		await timeout(5);
		assert.deepStrictEqual(sent('org/action'), [{ action: 'pause' }]);
	});

	test('ORG-170: edits carry the file hash and run one after another', async () => {
		let n = 1;
		const { find, sent, type } = await departmentSettings({
			respond: m => m.messageType === 'org/configSet' ? { ok: true, config: orgConfig({ file: { path: 'org.yaml', exists: true, hash: `h${++n}` } }) } : undefined,
		});
		type('knox-gui-org-set-seats-in-flight', '4');
		find('knox-gui-org-set-risky-remove-0')?.click();
		await timeout(10);
		type('knox-gui-org-set-risky', 'src/auth/**', false);
		find('knox-gui-org-set-risky-add')?.click();
		await timeout(10);
		assert.deepStrictEqual(sent('org/configSet'), [
			{ hash: 'h1', ops: [{ op: 'set', path: ['headcount', 'seatsInFlight'], value: 4 }] },
			{ hash: 'h2', ops: [{ op: 'unset', path: ['riskyPaths', 0] }] },
			{ hash: 'h3', ops: [{ op: 'add', path: ['riskyPaths'], value: 'src/auth/**' }] },
		]);
		assert.strictEqual((find('knox-gui-org-set-risky') as HTMLInputElement).value, '');
	});

	test('ORG-170: a refused edit says why next to the control and keeps what was typed', async () => {
		const { find, type } = await departmentSettings({ respond: m => m.messageType === 'org/configSet' ? { ok: false, error: 'headcount: too many' } : undefined });
		type('knox-gui-org-set-seats-in-flight', '99');
		await timeout(10);
		assert.strictEqual(find('knox-gui-org-set-seats-in-flight-error')?.textContent, 'headcount: too many');
		assert.strictEqual((find('knox-gui-org-set-seats-in-flight') as HTMLInputElement).value, '99');
		assert.strictEqual(find('knox-gui-org-set-error'), null);
	});

	test('ORG-170: unsaved text survives a repaint', async () => {
		const { find, store, type } = await departmentSettings();
		type('knox-gui-org-set-setup', 'npm run code', false);
		store.patch({ fontSize: 15 });
		assert.strictEqual((find('knox-gui-org-set-setup') as HTMLInputElement).value, 'npm run code');
	});

	test('ORG-170: seats and teams edit by row; a removal takes two clicks', async () => {
		const { find, sent } = await departmentSettings({ respond: m => m.messageType === 'org/configSet' ? { ok: true, config: orgConfig() } : undefined });
		find('knox-gui-org-set-seat-1-toggle')?.click();
		const holder = find('knox-gui-org-set-seat-1-holder') as HTMLSelectElement;
		holder.value = 'human';
		holder.dispatchEvent(new Event('change'));
		await timeout(10);
		find('knox-gui-org-set-seat-1-remove')?.click();
		await timeout(10);
		assert.strictEqual(sent('org/configSet').length, 1);
		find('knox-gui-org-set-seat-1-remove')?.click();
		await timeout(10);
		find('knox-gui-org-set-team-0-toggle')?.click();
		const lead = find('knox-gui-org-set-team-0-lead') as HTMLSelectElement;
		assert.deepStrictEqual([...lead.options].map(o => o.value), ['', 'tech-lead']);
		assert.deepStrictEqual(sent('org/configSet').map(d => (d as { ops: unknown[] }).ops[0]), [
			{ op: 'set', path: ['seats', 1, 'holder'], value: 'human' },
			{ op: 'unset', path: ['seats', 1] },
		]);
	});

	test('ORG-170: a role opens its file, or is copied to the workspace first', async () => {
		const { find, sent } = await departmentSettings({ respond: m => m.messageType === 'org/charterCustomize' ? { ok: true, uri: 'file:///w/engineer.md', config: orgConfig() } : undefined });
		find('knox-gui-org-set-role-tech-lead-toggle')?.click();
		assert.strictEqual(find('knox-gui-org-set-role-tech-lead-customize'), null);
		find('knox-gui-org-set-role-engineer-toggle')?.click();
		find('knox-gui-org-set-role-engineer-customize')?.click();
		await timeout(10);
		assert.deepStrictEqual(sent('org/charterCustomize'), [{ name: 'engineer' }]);
		assert.deepStrictEqual(sent('showFile'), [{ filepath: 'file:///w/engineer.md' }]);
	});

	test('ORG-170: the audit export says where the file is', async () => {
		const { find, sent } = await departmentSettings({ respond: m => m.messageType === 'org/auditExport' ? { ok: true, path: '/g/export.json', events: 12 } : undefined });
		find('knox-gui-org-set-audit')?.click();
		await timeout(10);
		assert.deepStrictEqual(sent('org/auditExport'), [{}]);
		assert.ok(find('knox-gui-org-set-notice')?.textContent?.includes('/g/export.json'));
	});

	test('ORG-170: a broken org.yaml, a folder that is not a repo, and no folder are all shown', async () => {
		const broken = await departmentSettings({ config: { errors: ['seats: no release seat'], problem: 'not a git repository' } });
		assert.ok(broken.find('knox-gui-org-set-invalid')?.textContent?.includes('no release seat'));
		assert.ok(broken.find('knox-gui-org-set-problem'));
		const none = await departmentSettings({ config: { workspace: undefined } });
		assert.ok(none.find('knox-gui-org-set-no-folder'));
		assert.strictEqual(none.find('knox-gui-org-set-seats'), null);
		assert.ok(none.find('knox-gui-org-set-enabled'));
	});
});
