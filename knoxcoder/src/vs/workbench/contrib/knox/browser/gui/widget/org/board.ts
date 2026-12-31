/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/** ORG-041: kanban by state, swimlanes by team. A card shows seat, risk, budget bar, and oracle badge. */

import * as DOM from '../../../../../../../base/browser/dom.js';
import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { IKnoxOrgBoard, IKnoxOrgCard, orgCardAriaLabel, orgSwimlanes } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { makeKnoxGuiActivatable } from '../a11y.js';
import { t } from '../t.js';
import { budgetBar, chip, el, icon } from './kit.js';

const ORACLE_ICON = { pass: 'circle-check', fail: 'circle-x', unverified: 'alert-circle', none: 'minus' } as const;

export function renderOrgCard(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, card: IKnoxOrgCard): HTMLElement {
	const selected = state.orgSelectedId === card.id;
	const node = el(parent, 'li', selected ? 'card is-selected' : 'card');
	node.setAttribute('data-testid', 'knox-gui-org-card');
	node.setAttribute('data-ticket', card.id);
	makeKnoxGuiActivatable(widget, node, { label: orgCardAriaLabel(card, (key, vars) => t(state, key, vars)) });
	node.setAttribute('aria-current', String(selected));
	widget.renderStore.add(DOM.addDisposableListener(node, 'click', () => void widget.controller.openOrgArtifact(card.id)));

	const top = el(node, 'div', 'card-top');
	el(top, 'span', 'card-id', card.id);
	chip(top, card.priority, `prio is-${card.priority.toLowerCase()}`);
	chip(top, card.risk, `risk is-${card.risk.toLowerCase()}`, t(state, 'orgRiskLevel', { level: card.risk }));
	el(top, 'span', 'spacer');
	const oracle = el(top, 'span', `oracle is-${card.oracle}`);
	oracle.title = t(state, `orgOracle_${card.oracle}`);
	oracle.setAttribute('data-testid', 'knox-gui-org-card-oracle');
	icon(oracle, ORACLE_ICON[card.oracle], 12);

	el(node, 'div', 'card-title', card.title);
	const meta = el(node, 'div', 'card-meta');
	icon(meta, 'user', 11);
	el(meta, 'span', card.assignee ? '' : 'muted', card.assignee ?? t(state, 'orgUnassigned'));
	if (card.estimate) {
		chip(meta, t(state, 'orgPoints', { n: card.estimate }), 'points');
	}
	if (card.acTotal) {
		chip(meta, `${card.acMet}/${card.acTotal}`, card.acMet === card.acTotal ? 'ac is-done' : 'ac', t(state, 'orgCriteriaMet', { met: card.acMet, total: card.acTotal }));
	}
	if (card.flag) {
		chip(meta, t(state, `orgState_${card.flag}`), `flag is-${card.flag}`);
	}
	budgetBar(node, state, card.budget);
	return node;
}

export function renderOrgBoard(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, board: IKnoxOrgBoard): void {
	if (board.epics.length > 1) {
		const filter = el(parent, 'div', 'filter');
		const label = el(filter, 'label', '', t(state, 'orgEpicFilter'));
		const select = el(filter, 'select', 'select');
		select.id = 'knox-gui-org-epic-filter';
		label.htmlFor = select.id;
		select.setAttribute('data-testid', 'knox-gui-org-epic-filter');
		const all = el(select, 'option', '', t(state, 'orgAllEpics'));
		all.value = '';
		for (const epic of board.epics) {
			const o = el(select, 'option', '', `${epic.id} ${epic.title}`);
			o.value = epic.id;
			o.selected = state.orgEpicFilter === epic.id;
		}
		widget.renderStore.add(DOM.addDisposableListener(select, 'change', () => widget.controller.setOrgEpicFilter(select.value)));
	}
	if (!board.cards.length) {
		const empty = el(parent, 'div', 'empty');
		empty.setAttribute('data-testid', 'knox-gui-org-board-empty');
		el(empty, 'p', 'empty-title', t(state, 'orgBoardEmptyTitle'));
		el(empty, 'p', 'muted', t(state, 'orgBoardEmptyBody'));
		return;
	}
	const grid = el(parent, 'div', 'board');
	grid.setAttribute('data-testid', 'knox-gui-org-board');
	grid.style.setProperty('--knox-org-columns', String(board.columns.length));
	const head = el(grid, 'div', 'board-row board-head');
	head.setAttribute('aria-hidden', 'true');
	for (const column of board.columns) {
		el(head, 'div', 'column-title', t(state, `orgColumn_${column}`));
	}
	for (const lane of orgSwimlanes(board, state.orgEpicFilter)) {
		const laneEl = el(grid, 'div', 'lane');
		laneEl.setAttribute('data-testid', 'knox-gui-org-lane');
		laneEl.setAttribute('data-team', lane.team);
		const laneName = lane.team ? lane.name : t(state, 'orgNoTeam');
		el(laneEl, 'div', 'lane-title', `${laneName} · ${lane.count}`);
		const row = el(laneEl, 'div', 'board-row');
		for (const column of board.columns) {
			const cards = lane.columns[column];
			const col = el(row, 'ul', 'column');
			col.setAttribute('data-column', column);
			col.setAttribute('aria-label', t(state, 'orgColumnLabel', { lane: laneName, column: t(state, `orgColumn_${column}`), count: cards.length }));
			for (const card of cards) {
				renderOrgCard(widget, col, state, card);
			}
		}
	}
}
