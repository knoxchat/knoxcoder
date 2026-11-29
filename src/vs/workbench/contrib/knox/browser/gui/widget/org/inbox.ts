/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * ORG-043: the CEO inbox. Decision requests with options and the HoE recommendation (one click answers), L3 RFC
 * approvals, budget overruns, and landed tickets with open criteria waiting for a CEO accept.
 */

import * as DOM from '../../../../../../../base/browser/dom.js';
import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { IKnoxOrgBoard, IKnoxOrgInboxItem } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';
import { button, chip, el, formatOrgTime, icon } from './kit.js';

const KIND_ICON = { decision: 'message-circle-question', rfc: 'file-text', budget: 'alert-triangle', acceptance: 'check-square', review: 'file-text' } as const;

function renderItem(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, item: IKnoxOrgInboxItem): void {
	const card = el(parent, 'li', `inbox-item is-${item.kind}`);
	card.setAttribute('data-testid', 'knox-gui-org-inbox-item');
	card.setAttribute('data-id', item.id);
	const titleId = `knox-gui-org-inbox-${item.id}`;
	card.setAttribute('aria-labelledby', titleId);
	const head = el(card, 'div', 'inbox-head');
	icon(head, KIND_ICON[item.kind], 14);
	chip(head, t(state, `orgInboxKind_${item.kind}`), `kind is-${item.kind}`);
	el(head, 'span', 'card-id', item.id);
	el(head, 'span', 'muted', t(state, 'orgFrom', { seat: item.from }));
	el(head, 'span', 'spacer');
	if (item.deadline) {
		el(head, 'span', 'muted', t(state, 'orgDeadline', { at: formatOrgTime(item.deadline) }));
	}
	const title = el(card, 'p', 'inbox-title', item.title);
	title.id = titleId;
	if (item.blocking.length) {
		const blocks = el(card, 'div', 'inbox-blocking');
		el(blocks, 'span', 'muted', t(state, 'orgBlocking'));
		for (const id of item.blocking) {
			button(widget, blocks, { label: id, tokens: 'link', ariaLabel: t(state, 'orgOpenTicket', { id }), onClick: () => void widget.controller.openOrgArtifact(id) });
		}
	}
	const actions = el(card, 'div', 'inbox-actions');
	const busy = state.orgActionBusy;
	switch (item.kind) {
		case 'decision':
		case 'budget': {
			for (const option of item.options ?? []) {
				const recommended = option.id === item.recommendation;
				const b = button(widget, actions, {
					label: recommended ? t(state, 'orgRecommendedOption', { label: option.label }) : option.label,
					title: option.consequence,
					tokens: recommended ? 'is-primary' : '',
					testId: 'knox-gui-org-decision-option',
					disabled: busy,
					onClick: () => void widget.controller.runOrgAction({ action: 'answerDecision', id: item.id, optionId: option.id }),
				});
				b.setAttribute('data-option', option.id);
			}
			const form = el(card, 'form', 'inbox-answer');
			const input = el(form, 'input', 'input');
			input.type = 'text';
			input.placeholder = t(state, 'orgAnswerPlaceholder');
			input.setAttribute('aria-label', t(state, 'orgAnswerPlaceholder'));
			input.setAttribute('data-testid', 'knox-gui-org-decision-text');
			const send = el(form, 'button', 'btn', t(state, 'orgAnswer'));
			send.type = 'submit';
			send.disabled = busy;
			widget.renderStore.add(DOM.addDisposableListener(form, 'submit', (e: Event) => {
				e.preventDefault();
				const text = input.value.trim();
				if (text) {
					void widget.controller.runOrgAction({ action: 'answerDecision', id: item.id, text });
				}
			}));
			break;
		}
		case 'rfc':
			button(widget, actions, { label: t(state, 'orgApproveRfc'), tokens: 'is-primary', testId: 'knox-gui-org-rfc-approve', disabled: busy, onClick: () => void widget.controller.runOrgAction({ action: 'approveRfc', id: item.id }) });
			button(widget, actions, { label: t(state, 'orgRejectRfc'), testId: 'knox-gui-org-rfc-reject', disabled: busy, onClick: () => void widget.controller.runOrgAction({ action: 'rejectRfc', id: item.id }) });
			button(widget, actions, { label: t(state, 'orgView'), onClick: () => void widget.controller.openOrgArtifact(item.id) });
			break;
		case 'review': {
			// ORG-145: a person holding a seat reviews the head they see; core checks the seat rules.
			const seat = item.seat, changeRequestId = item.changeRequestId, diffHash = item.diffHash;
			if (!seat || !changeRequestId || !diffHash) {
				break;
			}
			const review = (verdict: 'approve' | 'request_changes', summary?: string) =>
				void widget.controller.runOrgAction({ action: 'submitReview', seat, changeRequestId, diffHash, verdict, summary });
			button(widget, actions, { label: t(state, 'orgReviewApprove', { seat }), tokens: 'is-primary', testId: 'knox-gui-org-review-approve', disabled: busy, onClick: () => review('approve') });
			button(widget, actions, { label: t(state, 'orgView'), onClick: () => void widget.controller.openOrgArtifact(item.blocking[0] ?? item.id) });
			const form = el(card, 'form', 'inbox-answer');
			const input = el(form, 'input', 'input');
			input.type = 'text';
			input.placeholder = t(state, 'orgReviewChangesPlaceholder');
			input.setAttribute('aria-label', t(state, 'orgReviewChangesPlaceholder'));
			input.setAttribute('data-testid', 'knox-gui-org-review-text');
			const send = el(form, 'button', 'btn', t(state, 'orgReviewRequestChanges'));
			send.type = 'submit';
			send.disabled = busy;
			widget.renderStore.add(DOM.addDisposableListener(form, 'submit', (e: Event) => {
				e.preventDefault();
				const text = input.value.trim();
				if (text) {
					review('request_changes', text);
				}
			}));
			break;
		}
		case 'acceptance':
			button(widget, actions, { label: t(state, 'orgCeoAccept'), tokens: 'is-primary', testId: 'knox-gui-org-accept', disabled: busy, onClick: () => void widget.controller.runOrgAction({ action: 'accept', ticketId: item.id }) });
			button(widget, actions, { label: t(state, 'orgView'), onClick: () => void widget.controller.openOrgArtifact(item.id) });
			break;
	}
}

export function renderOrgInbox(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState, board: IKnoxOrgBoard): void {
	if (!board.inbox.length) {
		const empty = el(parent, 'div', 'empty');
		empty.setAttribute('data-testid', 'knox-gui-org-inbox-empty');
		el(empty, 'p', 'empty-title', t(state, 'orgInboxEmpty'));
		return;
	}
	const list = el(parent, 'ul', 'inbox');
	list.setAttribute('aria-label', t(state, 'orgInboxCount', { count: board.inbox.length }));
	for (const item of board.inbox) {
		renderItem(widget, list, state, item);
	}
}
