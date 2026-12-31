/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';
import { knoxGuiT } from './gui/knoxGuiI18n.js';
import {
	formatOrgCost,
	formatOrgTokens,
	orgBudgetLevel,
	orgBudgetPercent,
	orgCardAriaLabel,
	orgInboxCount,
	orgSeatAriaLabel,
	orgSwimlanes,
	orgTicketIdsIn,
	parseOrgBoard,
	parseOrgDetail,
	parseOrgLedger,
	splitOrgPatch,
} from '../common/knoxGuiOrg.js';

const tEn = (key: string, vars?: Record<string, string | number>) => knoxGuiT('en', key, vars);

suite('Knox Department view model (ORG-041 – ORG-047)', () => {
	ensureNoDisposablesAreLeakedInTestSuite();

	test('parseOrgBoard drops bad rows instead of failing', () => {
		const b = parseOrgBoard({
			enabled: true,
			ok: true,
			cards: [
				{ id: 'KX-1', column: 'ready', title: 'A', oracle: 'pass', budget: { usedTokens: 5 } },
				{ id: 'KX-2', column: 'not-a-column' },
				null,
				{ column: 'ready' },
			],
			seats: [{ id: 's', status: 'bogus', holder: 'robot' }],
			inbox: [{ id: 'DR-1', kind: 'decision', options: [{ id: 'a' }, { label: 'no id' }] }, { id: 'X', kind: 'spam' }],
			seq: 'nope',
		});
		assert.deepStrictEqual(b.cards.map(c => c.id), ['KX-1']);
		assert.strictEqual(b.cards[0].oracle, 'pass');
		assert.deepStrictEqual(b.seats[0], { id: 's', role: '', team: undefined, tier: 'mid', holder: 'agent', status: 'idle', ticketId: undefined, model: undefined, onDemand: false, background: false });
		assert.deepStrictEqual(b.inbox.map(i => [i.id, i.options?.length]), [['DR-1', 1]]);
		assert.strictEqual(b.seq, 0);
		assert.strictEqual(b.columns.length, 9);
		assert.strictEqual(parseOrgBoard(undefined).enabled, false);
	});

	test('swimlanes follow team order, put unowned cards last, and filter by epic', () => {
		const b = parseOrgBoard({
			enabled: true, ok: true,
			teams: [{ id: 'web', name: 'Web' }, { id: 'core', name: 'Core' }, { id: 'empty', name: 'Empty' }],
			cards: [
				{ id: 'KX-1', column: 'ready', team: 'core', epicId: 'EP-1' },
				{ id: 'KX-2', column: 'done', team: 'web', epicId: 'EP-2' },
				{ id: 'KX-3', column: 'ready', epicId: 'EP-1' },
			],
		});
		assert.deepStrictEqual(orgSwimlanes(b).map(l => [l.team, l.count]), [['web', 1], ['core', 1], ['', 1]]);
		assert.deepStrictEqual(orgSwimlanes(b, 'EP-1').map(l => l.team), ['core', '']);
		assert.deepStrictEqual(orgSwimlanes(b, 'EP-9').map(l => [l.team, l.count]), [['', 0]], 'an empty board keeps one lane');
	});

	test('budget bars use the 80% / 100% thresholds', () => {
		assert.strictEqual(orgBudgetPercent({ usedTokens: 50 }), undefined);
		assert.strictEqual(orgBudgetLevel({ usedTokens: 50 }), 'none');
		assert.strictEqual(orgBudgetLevel({ usedTokens: 79, allowanceTokens: 100 }), 'ok');
		assert.strictEqual(orgBudgetLevel({ usedTokens: 80, allowanceTokens: 100 }), 'warn');
		assert.strictEqual(orgBudgetLevel({ usedTokens: 130, allowanceTokens: 100 }), 'over');
		assert.strictEqual(orgBudgetPercent({ usedTokens: 130, allowanceTokens: 100 }), 100);
		assert.strictEqual(formatOrgTokens(1_234), '1.2k');
		assert.strictEqual(formatOrgTokens(2_500_000), '2.5M');
		assert.strictEqual(formatOrgCost(undefined), '');
		assert.strictEqual(formatOrgCost(0.001), '<$0.01');
	});

	test('screen-reader labels carry state, not colour (K-102)', () => {
		const [card] = parseOrgBoard({ enabled: true, ok: true, cards: [{ id: 'KX-4', title: 'T', column: 'in_progress', state: 'changes_requested', priority: 'P0', risk: 'L3', oracle: 'fail', acMet: 0, acTotal: 3, flag: 'changes_requested', budget: { usedTokens: 900, allowanceTokens: 1000 } }] }).cards;
		const label = orgCardAriaLabel(card, tEn);
		for (const part of ['KX-4: T', 'Changes requested', 'P0', 'Risk L3', 'Unassigned', 'Oracle failed', '0 of 3', '90%']) {
			assert.ok(label.includes(part), `${part} in ${label}`);
		}
		const seat = orgSeatAriaLabel({ id: 'tl', role: 'tech-lead', tier: 'top', holder: 'human', status: 'waiting', ticketId: 'KX-4', onDemand: false, background: false }, tEn);
		assert.ok(seat.includes('Tech Lead') && seat.includes('Waiting') && seat.includes('KX-4') && seat.includes('person'));
	});

	test('every dynamic key the view builds exists in both languages', () => {
		const states = ['intake', 'triaged', 'needs_design', 'design_review', 'ready', 'in_progress', 'in_review', 'changes_requested', 'approved', 'qa', 'security_review', 'queued', 'landing', 'landed', 'accepted', 'done', 'blocked', 'cancelled', 'escalated'];
		const keys = [
			...states.map(s => `orgState_${s}`),
			...['triaged', 'needs_design', 'ready', 'in_progress', 'in_review', 'approved', 'queued', 'landed', 'done'].map(c => `orgColumn_${c}`),
			...['pass', 'fail', 'unverified', 'none'].map(o => `orgOracle_${o}`),
			...['idle', 'working', 'waiting', 'parked'].map(s => `orgSeatStatus_${s}`),
			...['decision', 'rfc', 'budget', 'acceptance', 'review'].map(k => `orgInboxKind_${k}`),
		];
		for (const key of keys) {
			assert.notStrictEqual(knoxGuiT('en', key), key, `en ${key}`);
			assert.notStrictEqual(knoxGuiT('zh', key), key, `zh ${key}`);
		}
	});

	test('inbox count is zero while the Department is off', () => {
		assert.strictEqual(orgInboxCount(undefined), 0);
		assert.strictEqual(orgInboxCount(parseOrgBoard({ enabled: false, inbox: [{ id: 'DR-1', kind: 'decision' }] })), 0);
		assert.strictEqual(orgInboxCount(parseOrgBoard({ enabled: true, ok: true, inbox: [{ id: 'DR-1', kind: 'decision' }] })), 1);
	});

	test('splitOrgPatch counts per file and classifies lines', () => {
		const files = splitOrgPatch([
			'diff --git a/a.ts b/a.ts',
			'index 1..2 100644',
			'--- a/a.ts',
			'+++ b/a.ts',
			'@@ -1,2 +1,2 @@',
			' keep',
			'-old',
			'+new',
			'diff --git a/b.ts b/b.ts',
			'new file mode 100644',
			'+x',
		].join('\n'));
		assert.deepStrictEqual(files.map(f => [f.path, f.additions, f.deletions]), [['a.ts', 1, 1], ['b.ts', 1, 0]]);
		assert.deepStrictEqual(files[0].lines.map(l => l.kind), ['meta', 'meta', 'meta', 'hunk', 'ctx', 'del', 'add']);
	});

	test('ticket ids in replies, details, and ledger parse', () => {
		assert.deepStrictEqual(orgTicketIdsIn('Filed KX-12, KX-3 and KX-12 again; not KX-0 or XKX-4.'), ['KX-12', 'KX-3']);
		assert.strictEqual(parseOrgDetail({ kind: 'nope' }), undefined);
		const d = parseOrgDetail({ kind: 'ticket', ticket: { id: 'KX-1', acceptance: 'bad', scope: ['a', 1] } });
		if (!d || d.kind !== 'ticket') {
			throw new Error('expected a ticket detail');
		}
		assert.deepStrictEqual([d.ticket.acceptance, d.ticket.scope, d.reviews], [[], ['a'], []]);
		assert.strictEqual(parseOrgLedger(undefined).total.sessions, 0);
	});
	test('a review for a person in a seat keeps the seat and the head it is bound to (ORG-145)', () => {
		const b = parseOrgBoard({ enabled: true, ok: true, inbox: [{ id: 'CR-1', kind: 'review', seat: 'ui-lead', changeRequestId: 'CR-1', diffHash: 'a'.repeat(64), blocking: ['KX-1'] }] });
		assert.deepStrictEqual([b.inbox[0].kind, b.inbox[0].seat, b.inbox[0].changeRequestId, b.inbox[0].diffHash?.length], ['review', 'ui-lead', 'CR-1', 64]);
	});
});
