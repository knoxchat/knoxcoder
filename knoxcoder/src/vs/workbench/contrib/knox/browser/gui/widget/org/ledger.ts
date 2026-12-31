/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/** ORG-047: spend per epic / seat / model: tokens, cost when priced, wall time, steps, red oracles. */

import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { formatOrgCost, formatOrgDuration, formatOrgTokens, IKnoxOrgLedgerGroup } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';
import { button, el, formatOrgTime, section } from './kit.js';

function table(parent: HTMLElement, state: IKnoxGuiState, keyLabel: string, rows: IKnoxOrgLedgerGroup[], testId: string): void {
	const tbl = el(parent, 'table', 'table');
	tbl.setAttribute('data-testid', testId);
	const head = el(el(tbl, 'thead'), 'tr');
	for (const label of [keyLabel, t(state, 'orgTokensIn'), t(state, 'orgTokensOut'), t(state, 'orgCost'), t(state, 'orgWallTime'), t(state, 'orgSteps'), t(state, 'orgSessions'), t(state, 'orgRedOracles')]) {
		el(head, 'th', '', label).setAttribute('scope', 'col');
	}
	const body = el(tbl, 'tbody');
	for (const g of rows) {
		const tr = el(body, 'tr');
		el(tr, 'th', 'mono', g.key).setAttribute('scope', 'row');
		el(tr, 'td', 'num', formatOrgTokens(g.tokensIn));
		el(tr, 'td', 'num', formatOrgTokens(g.tokensOut));
		el(tr, 'td', 'num', formatOrgCost(g.costUsd) || '—');
		el(tr, 'td', 'num', formatOrgDuration(g.wallMs));
		el(tr, 'td', 'num', String(g.steps));
		el(tr, 'td', 'num', String(g.sessions));
		el(tr, 'td', g.redOracles ? 'num is-bad' : 'num', String(g.redOracles));
	}
}

export function renderOrgLedger(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState): void {
	const ledger = state.orgLedger;
	if (!ledger) {
		el(parent, 'div', 'empty', t(state, 'orgLoading')).setAttribute('role', 'status');
		return;
	}
	const total = ledger.total;
	const summary = el(parent, 'div', 'totals');
	summary.setAttribute('data-testid', 'knox-gui-org-ledger-total');
	const stat = (label: string, value: string) => {
		const s = el(summary, 'div', 'stat');
		el(s, 'span', 'stat-value', value);
		el(s, 'span', 'muted', label);
	};
	stat(t(state, 'orgTokens'), formatOrgTokens(total.tokensIn + total.tokensOut));
	stat(t(state, 'orgCost'), formatOrgCost(total.costUsd) || '—');
	stat(t(state, 'orgWallTime'), formatOrgDuration(total.wallMs));
	stat(t(state, 'orgSessions'), String(total.sessions));
	stat(t(state, 'orgRedOracles'), String(total.redOracles));
	if (!total.sessions) {
		el(parent, 'p', 'muted', t(state, 'orgLedgerEmpty'));
		return;
	}
	table(section(parent, t(state, 'orgByEpic'), 'knox-gui-org-ledger-epic'), state, t(state, 'orgEpic'), ledger.byEpic, 'knox-gui-org-ledger-by-epic');
	table(section(parent, t(state, 'orgBySeat'), 'knox-gui-org-ledger-seat'), state, t(state, 'orgSeat'), ledger.bySeat, 'knox-gui-org-ledger-by-seat');
	table(section(parent, t(state, 'orgByModel'), 'knox-gui-org-ledger-model'), state, t(state, 'orgModel'), ledger.byModel, 'knox-gui-org-ledger-by-model');
	const recent = section(parent, t(state, 'orgRecentSessions'), 'knox-gui-org-ledger-recent');
	const list = el(recent, 'ul', 'timeline');
	for (const row of ledger.recent) {
		const li = el(list, 'li', 'timeline-row');
		el(li, 'span', 'muted', formatOrgTime(row.at));
		el(li, 'span', 'mono', row.seat);
		if (row.ticketId) {
			const id = row.ticketId;
			button(widget, li, { label: id, tokens: 'link', ariaLabel: t(state, 'orgOpenTicket', { id }), onClick: () => void widget.controller.openOrgArtifact(id) });
		}
		el(li, 'span', 'mono muted', row.model);
		el(li, 'span', '', `${formatOrgTokens(row.tokensIn + row.tokensOut)} · ${formatOrgDuration(row.wallMs)}${row.oracle ? ` · ${t(state, `orgLedgerOracle_${row.oracle}`)}` : ''}`);
	}
}
