/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/** DOM builders for the Department view. Classes are `knox-gui-org-<token>` (media/knoxGuiOrg.css). */

import * as DOM from '../../../../../../../base/browser/dom.js';
import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { appendKnoxGuiSvg, KnoxGuiSvgIcon } from '../../knoxGuiIcons.js';
import { IKnoxOrgBudget, orgBudgetLevel, orgBudgetPercent, formatOrgCost, formatOrgTokens } from '../../../../common/knoxGuiOrg.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';

export function orgClasses(tokens: string): string {
	return tokens.split(' ').filter(Boolean).map(token => token.startsWith('knox-gui-') || token.startsWith('is-') ? token : `knox-gui-org-${token}`).join(' ');
}

export function el<K extends keyof HTMLElementTagNameMap>(parent: HTMLElement, tag: K, tokens = '', text?: string): HTMLElementTagNameMap[K] {
	const node = DOM.append(parent, DOM.$(tag)) as HTMLElementTagNameMap[K];
	if (tokens) {
		node.className = orgClasses(tokens);
	}
	if (text !== undefined) {
		node.textContent = text;
	}
	return node;
}

export function icon(parent: HTMLElement, name: KnoxGuiSvgIcon, size = 12): SVGSVGElement {
	const svg = appendKnoxGuiSvg(parent, name, size);
	svg.setAttribute('aria-hidden', 'true');
	return svg;
}

export function button(widget: KnoxGuiWidget, parent: HTMLElement, options: {
	label?: string;
	icon?: KnoxGuiSvgIcon;
	title?: string;
	ariaLabel?: string;
	tokens?: string;
	testId?: string;
	disabled?: boolean;
	pressed?: boolean;
	onClick: () => void;
}): HTMLButtonElement {
	const b = el(parent, 'button', `btn ${options.tokens ?? ''}`);
	b.type = 'button';
	if (options.icon) {
		icon(b, options.icon, 12);
	}
	if (options.label !== undefined) {
		el(b, 'span', '', options.label);
	}
	if (options.title) {
		b.title = options.title;
	}
	const aria = options.ariaLabel ?? (options.label === undefined ? options.title : undefined);
	if (aria) {
		b.setAttribute('aria-label', aria);
	}
	if (options.testId) {
		b.setAttribute('data-testid', options.testId);
	}
	if (options.pressed !== undefined) {
		b.setAttribute('aria-pressed', String(options.pressed));
	}
	b.disabled = Boolean(options.disabled);
	widget.renderStore.add(DOM.addDisposableListener(b, 'click', e => {
		e.stopPropagation();
		if (!b.disabled) {
			options.onClick();
		}
	}));
	return b;
}

export function chip(parent: HTMLElement, text: string, tokens: string, title?: string): HTMLElement {
	const c = el(parent, 'span', `chip ${tokens}`, text);
	if (title) {
		c.title = title;
	}
	return c;
}

/** Budget bar: filled to the allowance when one is set; spend label always. */
export function budgetBar(parent: HTMLElement, state: IKnoxGuiState, budget: IKnoxOrgBudget, testId?: string): HTMLElement {
	const wrap = el(parent, 'div', 'budget');
	const pct = orgBudgetPercent(budget);
	const level = orgBudgetLevel(budget);
	const label = pct === undefined
		? t(state, 'orgBudgetSpent', { tokens: formatOrgTokens(budget.usedTokens) })
		: t(state, 'orgBudgetUsed', { percent: pct });
	wrap.setAttribute('role', 'meter');
	wrap.setAttribute('aria-label', label);
	wrap.setAttribute('aria-valuemin', '0');
	wrap.setAttribute('aria-valuemax', '100');
	wrap.setAttribute('aria-valuenow', String(pct ?? 0));
	if (testId) {
		wrap.setAttribute('data-testid', testId);
	}
	const track = el(wrap, 'div', `budget-track is-${level}`);
	const fill = el(track, 'div', 'budget-fill');
	fill.style.width = `${pct ?? 0}%`;
	const cost = formatOrgCost(budget.costUsd);
	el(wrap, 'span', 'budget-label', `${formatOrgTokens(budget.usedTokens)}${budget.allowanceTokens ? ` / ${formatOrgTokens(budget.allowanceTokens)}` : ''}${cost ? ` · ${cost}` : ''}`);
	return wrap;
}

export function formatOrgTime(at: number): string {
	if (!at) {
		return '';
	}
	const d = new Date(at);
	const pad = (n: number) => String(n).padStart(2, '0');
	return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function section(parent: HTMLElement, title: string, testId?: string): HTMLElement {
	const s = el(parent, 'section', 'section');
	if (testId) {
		s.setAttribute('data-testid', testId);
	}
	const h = el(s, 'h3', 'section-title', title);
	h.id = `${testId ?? 'org-section'}-title`;
	s.setAttribute('aria-labelledby', h.id);
	return s;
}
