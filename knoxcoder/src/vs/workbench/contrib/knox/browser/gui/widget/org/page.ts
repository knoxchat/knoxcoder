/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Department view shell (ORG-041 to ORG-047): header (preset, pause / resume, refresh), tab bar (Board, Org chart,
 * Inbox, Ledger), notices, and the ticket detail drawer. Tabs follow the WAI-ARIA tabs pattern (arrow keys move).
 */

import * as DOM from '../../../../../../../base/browser/dom.js';
import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { ORG_TAB_IDS, KnoxOrgTabId } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';
import { button, el, icon } from './kit.js';
import { renderOrgBoard } from './board.js';
import { renderOrgChart } from './chart.js';
import { renderOrgInbox } from './inbox.js';
import { renderOrgLedger } from './ledger.js';
import { renderOrgDetail } from './detail.js';

const TAB_KEYS: Record<KnoxOrgTabId, string> = {
	board: 'orgTabBoard',
	chart: 'orgTabChart',
	inbox: 'orgTabInbox',
	ledger: 'orgTabLedger',
};

export function renderDepartment(widget: KnoxGuiWidget, body: HTMLElement, state: IKnoxGuiState): void {
	body.classList.add('knox-gui-org-page');
	body.setAttribute('data-testid', 'knox-gui-department');
	const board = state.orgBoard;
	if (!board) {
		if (!state.orgLoading) {
			void widget.controller.loadOrgBoard();
		}
		el(body, 'div', 'empty', t(state, 'orgLoading')).setAttribute('role', 'status');
		return;
	}
	if (!board.enabled) {
		const off = el(body, 'div', 'empty');
		off.setAttribute('data-testid', 'knox-gui-org-disabled');
		el(off, 'p', 'empty-title', t(state, 'orgDisabledTitle'));
		el(off, 'p', 'muted', t(state, 'orgDisabledBody'));
		return;
	}
	if (!board.ok) {
		const err = el(body, 'div', 'banner is-error', board.error ?? t(state, 'orgLoadFailed'));
		err.setAttribute('role', 'alert');
		err.setAttribute('data-testid', 'knox-gui-org-error');
		button(widget, body, { label: t(state, 'retry'), testId: 'knox-gui-org-retry', onClick: () => void widget.controller.loadOrgBoard() });
		return;
	}

	const header = el(body, 'div', 'header');
	el(header, 'h2', 'title', t(state, 'orgTitle'));
	if (board.preset) {
		el(header, 'span', 'muted', t(state, 'orgPreset', { preset: board.preset }));
	}
	el(header, 'span', 'spacer');
	const live = board.epics.some(e => e.state === 'open' || e.state === 'paused');
	// ORG-160: pick up interrupted epics and the ready backlog. Core decides what can move and refuses with a reason.
	if (!board.paused && board.cards.some(c => c.epicId ? board.epics.some(e => e.id === c.epicId && e.state === 'open') && c.column !== 'done' : c.state === 'ready')) {
		button(widget, header, { label: t(state, 'orgContinue'), title: t(state, 'orgContinueHint'), icon: 'rotate-cw', testId: 'knox-gui-org-continue', disabled: state.orgActionBusy, onClick: () => void widget.controller.runOrgAction({ action: 'continue' }) });
	}
	if (live) {
		button(widget, header, board.paused
			? { label: t(state, 'orgResume'), icon: 'rotate-cw', testId: 'knox-gui-org-resume', disabled: state.orgActionBusy, onClick: () => void widget.controller.runOrgAction({ action: 'resume' }) }
			: { label: t(state, 'orgPause'), icon: 'minus', testId: 'knox-gui-org-pause', disabled: state.orgActionBusy, onClick: () => void widget.controller.runOrgAction({ action: 'pause' }) });
	}
	button(widget, header, { icon: 'refresh-cw', title: t(state, 'orgRefresh'), testId: 'knox-gui-org-refresh', onClick: () => void widget.controller.loadOrgBoard({ quiet: true }) });

	if (board.paused) {
		const p = el(body, 'div', 'banner is-notice', t(state, 'orgPausedBanner'));
		p.setAttribute('role', 'status');
		p.setAttribute('data-testid', 'knox-gui-org-paused');
	}
	if (state.orgActionError) {
		const err = el(body, 'div', 'banner is-error');
		err.setAttribute('role', 'alert');
		err.setAttribute('data-testid', 'knox-gui-org-action-error');
		icon(err, 'alert-triangle', 12);
		el(err, 'span', '', t(state, 'orgActionRefused', { reason: state.orgActionError }));
	}
	for (const warning of board.warnings.slice(0, 3)) {
		el(body, 'div', 'banner is-warn', warning).setAttribute('data-testid', 'knox-gui-org-warning');
	}

	const tabs = el(body, 'div', 'tabs');
	tabs.setAttribute('role', 'tablist');
	tabs.setAttribute('aria-label', t(state, 'orgTitle'));
	const tabEls: HTMLButtonElement[] = [];
	for (const id of ORG_TAB_IDS) {
		const selected = state.orgTab === id;
		const tab = el(tabs, 'button', selected ? 'tab is-selected' : 'tab');
		tab.type = 'button';
		tab.id = `knox-gui-org-tab-${id}`;
		tab.setAttribute('role', 'tab');
		tab.setAttribute('aria-selected', String(selected));
		tab.setAttribute('aria-controls', 'knox-gui-org-tabpanel');
		tab.tabIndex = selected ? 0 : -1;
		tab.setAttribute('data-testid', `knox-gui-org-tab-${id}`);
		el(tab, 'span', '', t(state, TAB_KEYS[id]));
		if (id === 'inbox' && board.inbox.length) {
			const badge = el(tab, 'span', 'badge', String(board.inbox.length));
			badge.setAttribute('aria-label', t(state, 'orgInboxCount', { count: board.inbox.length }));
		}
		widget.renderStore.add(DOM.addDisposableListener(tab, 'click', () => widget.controller.setOrgTab(id)));
		tabEls.push(tab);
	}
	widget.renderStore.add(DOM.addDisposableListener(tabs, 'keydown', (e: KeyboardEvent) => {
		const index = ORG_TAB_IDS.indexOf(state.orgTab);
		const next = e.key === 'ArrowRight' ? index + 1 : e.key === 'ArrowLeft' ? index - 1 : e.key === 'Home' ? 0 : e.key === 'End' ? ORG_TAB_IDS.length - 1 : -2;
		if (next === -2) {
			return;
		}
		e.preventDefault();
		const id = ORG_TAB_IDS[(next + ORG_TAB_IDS.length) % ORG_TAB_IDS.length];
		widget.controller.setOrgTab(id);
		queueMicrotask(() => (widget.root.querySelector(`#knox-gui-org-tab-${id}`) as HTMLElement | null)?.focus());
	}));

	const layout = el(body, 'div', state.orgSelectedId ? 'layout has-detail' : 'layout');
	const panel = el(layout, 'div', 'tabpanel');
	panel.id = 'knox-gui-org-tabpanel';
	panel.setAttribute('role', 'tabpanel');
	panel.setAttribute('aria-labelledby', `knox-gui-org-tab-${state.orgTab}`);
	panel.setAttribute('data-testid', `knox-gui-org-panel-${state.orgTab}`);
	switch (state.orgTab) {
		case 'chart':
			renderOrgChart(widget, panel, state, board);
			break;
		case 'inbox':
			renderOrgInbox(widget, panel, state, board);
			break;
		case 'ledger':
			renderOrgLedger(widget, panel, state);
			break;
		default:
			renderOrgBoard(widget, panel, state, board);
	}
	if (state.orgSelectedId) {
		renderOrgDetail(widget, layout, state);
	}
}
