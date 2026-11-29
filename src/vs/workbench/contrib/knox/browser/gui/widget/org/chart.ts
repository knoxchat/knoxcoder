/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/** ORG-042: seats by team, with current ticket, status, and tier. */

import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { IKnoxOrgBoard, IKnoxOrgSeat, orgSeatAriaLabel } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';
import { button, chip, el, icon, section } from './kit.js';

/** HoE first, then managers, then the rest, then shared services: the section 2.1 chart top to bottom. */
const ROLE_ORDER = ['head-of-engineering', 'product-manager', 'architect', 'engineering-manager', 'qa', 'security', 'tech-lead', 'engineer', 'release', 'sre', 'writer', 'librarian', 'scout'];

function roleRank(role: string): number {
	const i = ROLE_ORDER.indexOf(role);
	return i < 0 ? ROLE_ORDER.length : i;
}

function renderSeat(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, seat: IKnoxOrgSeat): void {
	const row = el(parent, 'li', `seat is-${seat.status}`);
	row.setAttribute('data-testid', 'knox-gui-org-seat');
	row.setAttribute('data-seat', seat.id);
	row.setAttribute('aria-label', orgSeatAriaLabel(seat, (key, vars) => t(state, key, vars)));
	const dot = el(row, 'span', `status-dot is-${seat.status}`);
	dot.setAttribute('aria-hidden', 'true');
	icon(row, seat.holder === 'human' ? 'user' : 'bot', 12);
	el(row, 'span', 'seat-id', seat.id);
	el(row, 'span', 'muted', t(state, `orgRole_${seat.role}`));
	chip(row, t(state, 'orgTier', { tier: seat.tier }), `tier is-${seat.tier}`);
	el(row, 'span', `seat-status is-${seat.status}`, t(state, `orgSeatStatus_${seat.status}`));
	if (seat.onDemand) {
		chip(row, t(state, 'orgOnDemand'), 'tag');
	}
	if (seat.background) {
		chip(row, t(state, 'orgBackground'), 'tag');
	}
	el(row, 'span', 'spacer');
	if (seat.ticketId) {
		const id = seat.ticketId;
		button(widget, row, { label: id, tokens: 'link', ariaLabel: t(state, 'orgOpenTicket', { id }), onClick: () => void widget.controller.openOrgArtifact(id) });
	}
	if (seat.model) {
		el(row, 'span', 'muted mono', seat.model);
	}
}

export function renderOrgChart(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, board: IKnoxOrgBoard): void {
	const working = board.seats.filter(s => s.status === 'working').length;
	el(parent, 'p', 'muted', t(state, 'orgChartSummary', { seats: board.seats.length, working }));
	const byTeam = new Map<string, IKnoxOrgSeat[]>();
	for (const seat of board.seats) {
		const key = seat.team ?? '';
		(byTeam.get(key) ?? byTeam.set(key, []).get(key)!).push(seat);
	}
	const teams: { id: string; name: string }[] = [{ id: '', name: t(state, 'orgLeadership') }, ...board.teams.map(tm => ({ id: tm.id, name: tm.name }))];
	for (const team of teams) {
		const seats = byTeam.get(team.id);
		if (!seats?.length) {
			continue;
		}
		const s = section(parent, team.name, `knox-gui-org-team-${team.id || 'none'}`);
		const list = el(s, 'ul', 'seats');
		for (const seat of [...seats].sort((a, b) => roleRank(a.role) - roleRank(b.role) || a.id.localeCompare(b.id))) {
			renderSeat(widget, list, state, seat);
		}
	}
}
