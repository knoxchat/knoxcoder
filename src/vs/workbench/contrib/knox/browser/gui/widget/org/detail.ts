/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * ORG-044: ticket detail drawer. Acceptance criteria with evidence, the change request diff, reviews with inline
 * findings (bound to the head they read), test reports, ledger, handoffs, memos, and the event timeline. CEO
 * controls show only the moves core says the guards allow (`ceoTransitions`).
 */

import * as DOM from '../../../../../../../base/browser/dom.js';
import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { formatOrgCost, formatOrgDuration, formatOrgTokens, IKnoxOrgTicketDetail, ORG_PRIORITIES, splitOrgPatch } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';
import { button, chip, el, formatOrgTime, icon, section } from './kit.js';

/** Moves that get their own button; the rest stay in the "Move to" select. */
const PRIMARY_MOVES = new Set(['cancelled', 'done', 'ready']);

function renderCeoControls(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const box = el(parent, 'div', 'ceo-controls');
	box.setAttribute('data-testid', 'knox-gui-org-ceo-controls');
	const busy = state.orgActionBusy;
	const id = d.ticket.id;
	if (d.ticket.state === 'landed') {
		button(widget, box, { label: t(state, 'orgCeoAccept'), tokens: 'is-primary', testId: 'knox-gui-org-accept', disabled: busy, onClick: () => void widget.controller.runOrgAction({ action: 'accept', ticketId: id }) });
	}
	for (const to of d.ceoTransitions.filter(s => PRIMARY_MOVES.has(s))) {
		button(widget, box, {
			label: t(state, `orgMoveTo_${to}`),
			tokens: to === 'cancelled' ? 'is-danger' : '',
			testId: `knox-gui-org-move-${to}`,
			disabled: busy,
			onClick: () => void widget.controller.runOrgAction(to === 'cancelled' ? { action: 'cancel', ticketId: id } : { action: 'transition', ticketId: id, to }),
		});
	}
	const other = d.ceoTransitions.filter(s => !PRIMARY_MOVES.has(s));
	if (other.length) {
		const select = el(box, 'select', 'select');
		select.setAttribute('aria-label', t(state, 'orgMoveTo'));
		select.setAttribute('data-testid', 'knox-gui-org-move-select');
		el(select, 'option', '', t(state, 'orgMoveTo')).value = '';
		for (const to of other) {
			el(select, 'option', '', t(state, `orgState_${to}`)).value = to;
		}
		select.disabled = busy;
		widget.renderStore.add(DOM.addDisposableListener(select, 'change', () => {
			if (select.value) {
				void widget.controller.runOrgAction({ action: 'transition', ticketId: id, to: select.value });
			}
		}));
	}
	const prio = el(box, 'select', 'select');
	prio.setAttribute('aria-label', t(state, 'orgPriority'));
	prio.setAttribute('data-testid', 'knox-gui-org-priority');
	for (const p of ORG_PRIORITIES) {
		const o = el(prio, 'option', '', p);
		o.value = p;
		o.selected = p === d.ticket.priority;
	}
	prio.disabled = busy;
	widget.renderStore.add(DOM.addDisposableListener(prio, 'change', () => {
		void widget.controller.runOrgAction({ action: 'reprioritise', ticketId: id, priority: prio.value as typeof ORG_PRIORITIES[number] });
	}));

	const form = el(parent, 'form', 'comment');
	const input = el(form, 'textarea', 'input');
	input.rows = 2;
	input.placeholder = t(state, 'orgCommentPlaceholder');
	input.setAttribute('aria-label', t(state, 'orgCommentPlaceholder'));
	input.setAttribute('data-testid', 'knox-gui-org-comment');
	const send = el(form, 'button', 'btn', t(state, 'orgComment'));
	send.type = 'submit';
	send.disabled = busy;
	widget.renderStore.add(DOM.addDisposableListener(form, 'submit', (e: Event) => {
		e.preventDefault();
		const body = input.value.trim();
		if (body) {
			void widget.controller.runOrgAction({ action: 'comment', id, body });
		}
	}));
}

function renderAcceptance(parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const s = section(parent, t(state, 'orgAcceptance'), 'knox-gui-org-ac');
	const list = el(s, 'ul', 'ac-list');
	for (const ac of d.ticket.acceptance) {
		const li = el(list, 'li', ac.met ? 'ac-item is-met' : 'ac-item');
		li.setAttribute('data-testid', 'knox-gui-org-ac-item');
		const box = el(li, 'span', 'ac-box');
		box.setAttribute('role', 'img');
		box.setAttribute('aria-label', t(state, ac.met ? 'orgCriterionMet' : 'orgCriterionOpen'));
		icon(box, ac.met ? 'check-square' : 'square', 12);
		el(li, 'span', 'ac-text', `${ac.id}: ${ac.text}`);
		if (ac.evidence) {
			chip(li, ac.evidence, 'evidence', t(state, 'orgEvidence'));
		}
	}
	if (!d.ticket.acceptance.length) {
		el(s, 'p', 'muted', t(state, 'orgNone'));
	}
}

function renderChangeRequest(parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const cr = d.changeRequest;
	const s = section(parent, t(state, 'orgChangeRequest'), 'knox-gui-org-cr');
	if (!cr) {
		el(s, 'p', 'muted', t(state, 'orgNoChangeRequest'));
		return;
	}
	const head = el(s, 'div', 'row');
	el(head, 'span', 'card-id', cr.id);
	chip(head, t(state, `orgCrState_${cr.state}`), 'tag');
	el(head, 'span', 'mono muted', cr.branch);
	el(head, 'span', 'mono muted', cr.headDiffHash.slice(0, 12)).title = cr.headDiffHash;
	const oracles = el(s, 'div', 'row');
	if (!cr.oracles.length) {
		chip(oracles, t(state, 'orgOracle_unverified'), 'oracle-chip is-unverified');
	}
	for (const o of cr.oracles) {
		chip(oracles, `${o.kind}${o.command ? ` ${o.command}` : ''}: ${t(state, o.passed ? 'orgPass' : 'orgFail')}`, `oracle-chip is-${o.passed ? 'pass' : 'fail'}`);
	}
	if (!cr.patch) {
		el(s, 'p', 'muted', t(state, 'orgPatchUnavailable'));
		return;
	}
	const files = splitOrgPatch(cr.patch);
	const diff = el(s, 'div', 'diff');
	diff.setAttribute('data-testid', 'knox-gui-org-diff');
	for (const file of files) {
		const details = el(diff, 'details', 'diff-file');
		details.open = files.length <= 3;
		const summary = el(details, 'summary', 'diff-file-head');
		el(summary, 'span', 'mono', file.path);
		el(summary, 'span', 'diff-add', `+${file.additions}`);
		el(summary, 'span', 'diff-del', `-${file.deletions}`);
		const pre = el(details, 'pre', 'diff-body');
		for (const line of file.lines) {
			el(pre, 'div', `diff-line is-${line.kind}`, line.text);
		}
		// Inline review findings for this file, under the diff.
		for (const review of d.reviews) {
			for (const f of review.findings.filter(x => x.file === file.path)) {
				const note = el(details, 'div', `finding is-${f.severity}${review.current ? '' : ' is-stale'}`);
				note.setAttribute('data-testid', 'knox-gui-org-inline-finding');
				el(note, 'span', 'mono', `${review.reviewer}${f.line ? ` L${f.line}` : ''}`);
				chip(note, f.severity, `sev is-${f.severity}`);
				el(note, 'span', '', f.message);
			}
		}
	}
	if (cr.patchTruncated) {
		el(s, 'p', 'muted', t(state, 'orgPatchTruncated'));
	}
}

/** ORG-194: every kept round, its check and reviews, the landing, and a diff between any two. */
function renderHistory(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const h = d.history;
	if (!h) {
		return;
	}
	const s = section(parent, t(state, 'orgHistory'), 'knox-gui-org-history');
	const id = d.ticket.id;
	h.rounds.forEach((r, i) => {
		const row = el(s, 'div', 'row');
		row.setAttribute('data-testid', 'knox-gui-org-round');
		el(row, 'span', 'card-id', t(state, 'orgRound', { n: r.n }));
		el(row, 'span', 'mono', r.seat);
		if (r.passed !== undefined) {
			chip(row, t(state, r.passed ? 'orgPass' : 'orgFail'), r.passed ? 'tag is-pass' : 'tag is-fail');
		}
		if (r.attempt) {
			chip(row, t(state, 'orgStartedOver'), 'tag');
		}
		for (const review of r.reviews) {
			chip(row, review, 'tag');
		}
		el(row, 'span', 'muted', `${t(state, 'orgFiles', { count: r.files })} · ${formatOrgTime(r.at)}`);
		const before = h.rounds[i - 1];
		if (before) {
			button(widget, row, { label: t(state, 'orgDiffRounds', { from: before.n, to: r.n }), tokens: 'link', testId: `knox-gui-org-diff-${before.n}-${r.n}`, onClick: () => void widget.controller.showOrgTicketDiff(id, before.n, r.n) });
		}
		button(widget, row, { label: t(state, 'orgDiffBase'), tokens: 'link', testId: `knox-gui-org-diff-0-${r.n}`, onClick: () => void widget.controller.showOrgTicketDiff(id, 0, r.n) });
	});
	if (h.landing) {
		const l = h.landing;
		const row = el(s, 'div', 'row');
		row.setAttribute('data-testid', 'knox-gui-org-landing');
		chip(row, t(state, `orgLanding_${l.status === 'reverted' || l.status === 'off_tree' ? l.status : 'live'}`), 'tag');
		el(row, 'span', 'mono', `${l.changeRequestId} · ${l.checkpointId}`);
		el(row, 'span', 'muted', `${formatOrgTime(l.at)} · ${t(state, 'orgLandingMemory', { cited: l.cited, learned: l.learned })}${l.recipe ? ` · ${t(state, `orgRecipe_${l.recipe === 'replayed' ? 'replayed' : 'captured'}`)}` : ''}`);
		if (l.reason) {
			el(s, 'p', 'muted', l.reason);
		}
	}
	const diff = state.orgTicketDiff;
	if (diff?.ticketId === id) {
		const box = el(s, 'div', 'diff-box');
		box.setAttribute('data-testid', 'knox-gui-org-round-diff');
		el(box, 'p', 'mono muted', diff.from === 0 ? t(state, 'orgDiffBaseTitle', { to: diff.to }) : t(state, 'orgDiffRounds', { from: diff.from, to: diff.to }));
		el(box, 'pre', 'json', diff.error ?? (diff.diff === undefined ? t(state, 'orgLoading') : diff.diff || t(state, 'orgNoDifference')));
		if (diff.truncated) {
			el(box, 'p', 'muted', t(state, 'orgPatchTruncated'));
		}
	}
}

function renderReviews(parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const s = section(parent, t(state, 'orgReviews'), 'knox-gui-org-reviews');
	if (!d.reviews.length) {
		el(s, 'p', 'muted', t(state, 'orgNone'));
		return;
	}
	for (const r of d.reviews) {
		const row = el(s, 'div', r.current ? 'review' : 'review is-stale');
		row.setAttribute('data-testid', 'knox-gui-org-review');
		const head = el(row, 'div', 'row');
		el(head, 'span', 'card-id', r.id);
		el(head, 'span', 'mono', r.reviewer);
		chip(head, t(state, `orgVerdict_${r.verdict}`), `verdict is-${r.verdict}`);
		if (!r.current) {
			chip(head, t(state, 'orgStaleReview'), 'tag', t(state, 'orgStaleReviewHint'));
		}
		el(head, 'span', 'muted', formatOrgTime(r.createdAt));
		const list = el(row, 'ul', 'findings');
		for (const f of r.findings) {
			el(list, 'li', `is-${f.severity}`, `${f.severity} ${f.file}${f.line ? `:${f.line}` : ''}: ${f.message}`);
		}
	}
}

function renderTests(parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const s = section(parent, t(state, 'orgTestReports'), 'knox-gui-org-tests');
	if (!d.testReports.length) {
		el(s, 'p', 'muted', t(state, 'orgNone'));
		return;
	}
	for (const r of d.testReports) {
		const row = el(s, 'div', r.current ? 'review' : 'review is-stale');
		const head = el(row, 'div', 'row');
		el(head, 'span', 'card-id', r.id);
		el(head, 'span', 'mono', r.seat);
		if (!r.current) {
			chip(head, t(state, 'orgStaleReview'), 'tag');
		}
		const list = el(row, 'ul', 'findings');
		for (const run of r.runs) {
			el(list, 'li', run.passed ? 'is-pass' : 'is-fail', `${t(state, run.passed ? 'orgPass' : 'orgFail')} · ${run.command}${run.durationMs !== undefined ? ` · ${formatOrgDuration(run.durationMs)}` : ''}`);
		}
		if (r.newTests.length) {
			el(row, 'p', 'muted', t(state, 'orgNewTests', { files: r.newTests.join(', ') }));
		}
	}
}

function renderLedger(parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	const s = section(parent, t(state, 'orgTabLedger'), 'knox-gui-org-detail-ledger');
	if (!d.ledger.length) {
		el(s, 'p', 'muted', t(state, 'orgNone'));
		return;
	}
	const list = el(s, 'ul', 'timeline');
	for (const l of d.ledger) {
		const cost = formatOrgCost(l.costUsd);
		el(list, 'li', 'timeline-row', `${formatOrgTime(l.at)} · ${l.seat} · ${l.model} · ${formatOrgTokens(l.tokensIn + l.tokensOut)}${cost ? ` · ${cost}` : ''} · ${l.steps} ${t(state, 'orgSteps')}${l.oracle ? ` · ${t(state, `orgLedgerOracle_${l.oracle}`)}` : ''}`);
	}
}

function renderNotes(parent: HTMLElement, state: IKnoxGuiState, d: IKnoxOrgTicketDetail): void {
	if (d.handoffs.length) {
		const s = section(parent, t(state, 'orgHandoffs'), 'knox-gui-org-handoffs');
		for (const h of d.handoffs) {
			el(s, 'p', '', `${h.id} · ${h.from}${h.to ? ` → ${h.to}` : ''} (${h.reason}): ${h.nextStep}`);
		}
	}
	if (d.memos.length) {
		const s = section(parent, t(state, 'orgMemos'), 'knox-gui-org-memos');
		for (const m of d.memos) {
			const row = el(s, 'div', 'memo');
			el(row, 'p', 'mono muted', `${m.id} · ${m.from} · ${formatOrgTime(m.createdAt)}`);
			el(row, 'p', 'memo-subject', m.subject);
			el(row, 'p', 'memo-body', m.body);
		}
	}
	const s = section(parent, t(state, 'orgTimeline'), 'knox-gui-org-timeline');
	const list = el(s, 'ol', 'timeline');
	for (const e of d.timeline) {
		el(list, 'li', 'timeline-row', `${formatOrgTime(e.at)} · ${e.actor} · ${e.id} ${e.op}${e.reason ? ` · ${e.reason}` : ''}`);
	}
}

export function renderOrgDetail(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState): void {
	const drawer = el(parent, 'aside', 'detail');
	drawer.setAttribute('data-testid', 'knox-gui-org-detail');
	drawer.setAttribute('aria-label', t(state, 'orgDetailLabel', { id: state.orgSelectedId ?? '' }));
	const bar = el(drawer, 'div', 'detail-bar');
	el(bar, 'span', 'card-id', state.orgSelectedId ?? '');
	el(bar, 'span', 'spacer');
	button(widget, bar, { icon: 'x', title: t(state, 'close'), testId: 'knox-gui-org-detail-close', onClick: () => widget.controller.closeOrgArtifact() });
	widget.renderStore.add(DOM.addDisposableListener(drawer, 'keydown', (e: KeyboardEvent) => {
		if (e.key === 'Escape') {
			e.preventDefault();
			widget.controller.closeOrgArtifact();
		}
	}));
	const d = state.orgDetail;
	if (!d) {
		el(drawer, 'p', 'muted', t(state, state.orgDetailLoading ? 'orgLoading' : 'orgNotFound')).setAttribute('role', 'status');
		return;
	}
	if (d.kind === 'artifact') {
		el(drawer, 'p', 'muted', t(state, 'orgArtifactKind', { kind: d.artifactKind }));
		el(drawer, 'pre', 'json', JSON.stringify(d.row, null, 2));
		const s = section(drawer, t(state, 'orgTimeline'), 'knox-gui-org-timeline');
		const list = el(s, 'ol', 'timeline');
		for (const e of d.timeline) {
			el(list, 'li', 'timeline-row', `${formatOrgTime(e.at)} · ${e.actor} · ${e.op}${e.reason ? ` · ${e.reason}` : ''}`);
		}
		return;
	}
	const tk = d.ticket;
	el(drawer, 'h3', 'detail-title', tk.title);
	const meta = el(drawer, 'div', 'row');
	chip(meta, t(state, `orgState_${tk.state}`), 'tag');
	chip(meta, tk.priority, `prio is-${tk.priority.toLowerCase()}`);
	chip(meta, tk.risk, `risk is-${tk.risk.toLowerCase()}`, t(state, 'orgRiskLevel', { level: tk.risk }));
	chip(meta, tk.type, 'tag');
	el(meta, 'span', 'muted', tk.assignee ? t(state, 'orgAssignedTo', { seat: tk.assignee }) : t(state, 'orgUnassigned'));
	if (tk.epicId) {
		el(meta, 'span', 'muted mono', tk.epicId);
	}
	if (tk.description) {
		el(drawer, 'p', 'description', tk.description);
	}
	if (tk.scope.length) {
		el(drawer, 'p', 'muted mono', t(state, 'orgScope', { paths: tk.scope.join(', ') }));
	}
	if (tk.deps.length || tk.blockedBy?.length) {
		const deps = el(drawer, 'div', 'row');
		for (const id of [...tk.deps, ...(tk.blockedBy ?? [])]) {
			button(widget, deps, { label: id, tokens: 'link', ariaLabel: t(state, 'orgOpenTicket', { id }), onClick: () => void widget.controller.openOrgArtifact(id) });
		}
	}
	renderCeoControls(widget, drawer, state, d);
	renderAcceptance(drawer, state, d);
	renderChangeRequest(drawer, state, d);
	renderHistory(widget, drawer, state, d);
	renderReviews(drawer, state, d);
	renderTests(drawer, state, d);
	renderLedger(drawer, state, d);
	renderNotes(drawer, state, d);
}
