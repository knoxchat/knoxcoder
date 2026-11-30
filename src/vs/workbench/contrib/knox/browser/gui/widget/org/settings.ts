/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Settings → Department (ORG-170): the `knoxchat.org.*` settings, every org.yaml key, role charters, department
 * actions, the active roadmap, and scorecards. Nothing is checked here: core refuses an edit that would not leave a
 * valid org, and the reason shows next to the control it came from.
 */

import * as DOM from '../../../../../../../base/browser/dom.js';
import type { KnoxGuiWidget } from '../../knoxGuiWidget.js';
import { IKnoxOrgBoard, formatOrgTokens } from '../../../../common/knoxGuiOrg.js';
import { formatOrgRate, IKnoxOrgConfig, IKnoxOrgConfigCharter, IKnoxOrgConfigSeat, IKnoxOrgHostSettings, KnoxOrgConfigOp, KnoxOrgConfigPath, ORG_PRESET_SETTINGS, ORG_ROLE_IDS, ORG_SEAT_TIERS, orgLeadCandidates, orgSeatIds } from '../../../../common/knoxGuiOrgSettings.js';
import { IKnoxGuiState } from '../../../../common/knoxGuiState.js';
import { t } from '../t.js';
import { button, chip, el, formatOrgTime, icon, orgClasses } from './kit.js';
import { KNOX_OPEN_DEPARTMENT_COMMAND } from '../../controller/org.js';

/** What the page remembers across repaints: unsaved text, open rows, and a reset waiting for its second click. */
interface IOrgSettingsUi {
	drafts: Map<string, string>;
	open: Set<string>;
	confirm?: string;
	auditRange: string;
	pointerDown: boolean;
	/** Saves held until the pointer is up, so the repaint does not swallow the click that caused the blur. */
	held: (() => void)[];
}

const UI = new WeakMap<KnoxGuiWidget, IOrgSettingsUi>();

function uiOf(widget: KnoxGuiWidget): IOrgSettingsUi {
	let ui = UI.get(widget);
	if (!ui) {
		ui = { drafts: new Map(), open: new Set(), auditRange: 'all', pointerDown: false, held: [] };
		UI.set(widget, ui);
	}
	return ui;
}

/** Everything a control needs. */
interface IPage {
	widget: KnoxGuiWidget;
	state: IKnoxGuiState;
	ui: IOrgSettingsUi;
	config: IKnoxOrgConfig;
	/** Fields painted this time; an error for one of them is not repeated in the top banner. */
	painted: Set<string>;
}

const fieldId = (field: string) => `knox-gui-org-set-${field}`;

function card(parent: HTMLElement, title: string, testId: string, hint?: string): HTMLElement {
	const c = DOM.append(parent, DOM.$('section.knox-gui-settings-card.knox-gui-org-set-card'));
	c.setAttribute('data-testid', `knox-gui-org-set-${testId}`);
	const h = DOM.append(c, DOM.$('h3.knox-gui-cyan', undefined, title));
	h.id = `knox-gui-org-set-${testId}-title`;
	c.setAttribute('aria-labelledby', h.id);
	if (hint) {
		el(c, 'p', 'muted', hint);
	}
	return c;
}

function fieldError(page: IPage, parent: HTMLElement, field: string): void {
	page.painted.add(field);
	const error = page.state.orgConfigError;
	if (error?.field === field) {
		const row = el(parent, 'div', 'banner is-error', error.message);
		row.setAttribute('role', 'alert');
		row.setAttribute('data-testid', `${fieldId(field)}-error`);
	}
}

function row(page: IPage, parent: HTMLElement, field: string, label: string, hint?: string): HTMLElement {
	const wrap = el(parent, 'div', 'set-field');
	const line = el(wrap, 'div', 'set-row');
	const labels = el(line, 'div', 'set-labels');
	const name = el(labels, 'label', '', label);
	name.htmlFor = fieldId(field);
	if (hint) {
		el(labels, 'span', 'muted', hint);
	}
	const control = el(line, 'div', 'set-control');
	fieldError(page, wrap, field);
	return control;
}

function toggle(page: IPage, parent: HTMLElement, field: string, label: string, hint: string | undefined, value: boolean, onChange: (value: boolean) => void): void {
	const control = row(page, parent, field, label, hint);
	const sw = page.widget.customSwitch(control, value, () => onChange(!value), 16, label);
	sw.id = fieldId(field);
	sw.setAttribute('data-testid', fieldId(field));
}

function select(page: IPage, parent: HTMLElement, field: string, options: { value: string; label: string }[], value: string, label: string, onChange: (value: string) => void, disabled = false): HTMLSelectElement {
	const s = DOM.append(parent, DOM.$('select.knox-gui-select')) as HTMLSelectElement;
	s.id = fieldId(field);
	s.setAttribute('data-testid', fieldId(field));
	s.setAttribute('aria-label', label);
	s.disabled = disabled;
	// A value the list does not have (a removed team, a renamed model) must show, not turn into the first option.
	const all = options.some(o => o.value === value) ? options : [...options, { value, label: value }];
	for (const o of all) {
		const option = DOM.append(s, DOM.$('option')) as HTMLOptionElement;
		option.value = o.value;
		option.textContent = o.label;
		option.selected = o.value === value;
	}
	page.widget.renderStore.add(DOM.addDisposableListener(s, 'change', () => onChange(s.value)));
	return s;
}

function whenPointerUp(ui: IOrgSettingsUi, save: () => void): void {
	if (ui.pointerDown) {
		ui.held.push(save);
	} else {
		save();
	}
}

/** Text that saves on Enter or blur. Unsaved text survives a repaint, and a refused save keeps it. */
function textInput(page: IPage, parent: HTMLElement, field: string, value: string, label: string, options: { placeholder?: string; numeric?: boolean; save?: (value: string) => Promise<boolean>; enter?: () => void }): HTMLInputElement {
	const { ui, widget } = page;
	const input = el(parent, 'input', 'input');
	input.type = 'text';
	input.id = fieldId(field);
	input.setAttribute('data-testid', fieldId(field));
	input.setAttribute('aria-label', label);
	input.placeholder = options.placeholder ?? '';
	input.spellcheck = false;
	if (options.numeric) {
		input.inputMode = 'numeric';
	}
	input.value = ui.drafts.get(field) ?? value;
	widget.renderStore.add(DOM.addDisposableListener(input, 'input', () => ui.drafts.set(field, input.value)));
	widget.renderStore.add(DOM.addDisposableListener(input, 'keydown', (e: KeyboardEvent) => {
		if (e.key === 'Enter' && !e.isComposing) {
			e.preventDefault();
			if (options.enter) {
				options.enter();
			} else {
				input.blur();
			}
		}
	}));
	const save = options.save;
	if (save) {
		widget.renderStore.add(DOM.addDisposableListener(input, 'change', () => {
			const next = input.value.trim();
			if (next === value) {
				ui.drafts.delete(field);
				return;
			}
			whenPointerUp(ui, () => void save(next).then(ok => {
				// Typed on meanwhile: keep the newer text.
				if (ok && ui.drafts.get(field)?.trim() === next) {
					ui.drafts.delete(field);
				}
			}));
		}));
	}
	return input;
}

function edit(page: IPage, field: string, ...ops: KnoxOrgConfigOp[]): Promise<boolean> {
	return page.widget.controller.editOrgConfig(ops, field);
}

/** `value` set, or the key removed when there is none. */
function setOrUnset(path: KnoxOrgConfigPath, value: unknown): KnoxOrgConfigOp {
	return value === undefined || value === '' ? { op: 'unset', path } : { op: 'set', path, value };
}

function numberRow(page: IPage, parent: HTMLElement, field: string, label: string, hint: string, value: number, path: KnoxOrgConfigPath): void {
	const control = row(page, parent, field, label, hint);
	textInput(page, control, field, String(value), label, {
		numeric: true,
		// Not a number: send the text, and core says what it expects.
		save: text => edit(page, field, setOrUnset(path, /^\d+$/.test(text) ? Number(text) : text)),
	});
}

/** A list of strings: one chip per entry with a remove button, and an add box (or a picker when `choices` is given). */
function list(page: IPage, parent: HTMLElement, field: string, label: string, hint: string, values: readonly string[], path: KnoxOrgConfigPath, options: { placeholder?: string; choices?: string[]; unknown?: (value: string) => string | undefined } = {}): void {
	const { widget, state, ui } = page;
	const wrap = el(parent, 'div', 'set-field');
	const labels = el(wrap, 'div', 'set-labels');
	el(labels, 'label', '', label).htmlFor = fieldId(field);
	el(labels, 'span', 'muted', hint);
	const chips = el(wrap, 'ul', 'set-chips');
	chips.setAttribute('aria-label', label);
	chips.setAttribute('data-testid', `${fieldId(field)}-list`);
	values.forEach((value, index) => {
		const item = el(chips, 'li', 'set-chip');
		el(item, 'span', 'mono', value);
		const problem = options.unknown?.(value);
		if (problem) {
			icon(item, 'alert-triangle', 12);
			el(item, 'span', 'muted', problem);
		}
		button(widget, item, { icon: 'x', tokens: 'set-remove', title: t(state, 'orgSetRemove', { name: value }), testId: `${fieldId(field)}-remove-${index}`, onClick: () => void edit(page, field, { op: 'unset', path: [...path, index] }) });
	});
	const add = (value: string) => {
		const next = value.trim();
		if (!next) {
			return;
		}
		void edit(page, field, { op: 'add', path, value: next }).then(ok => {
			if (ok) {
				ui.drafts.delete(field);
				widget.render();
			}
		});
	};
	const line = el(wrap, 'div', 'set-add');
	if (options.choices) {
		const left = options.choices.filter(c => !values.includes(c));
		select(page, line, field, [{ value: '', label: t(state, 'orgSetAddModel') }, ...left.map(c => ({ value: c, label: c }))], '', label, add, !left.length);
	} else {
		const input = textInput(page, line, field, '', label, { placeholder: options.placeholder, enter: () => add(input.value) });
		button(widget, line, { icon: 'plus', label: t(state, 'orgSetAdd'), ariaLabel: t(state, 'orgSetAddTo', { name: label }), testId: `${fieldId(field)}-add`, onClick: () => add(input.value) });
	}
	fieldError(page, wrap, field);
}

/** A remove or reset that takes a second click. */
function confirmButton(page: IPage, parent: HTMLElement, id: string, label: string, confirmLabel: string, onConfirm: () => void): void {
	const { ui, widget } = page;
	const armed = ui.confirm === id;
	button(widget, parent, {
		label: armed ? confirmLabel : label,
		tokens: armed ? 'is-danger' : '',
		testId: `knox-gui-org-set-${id}`,
		onClick: () => {
			ui.confirm = armed ? undefined : id;
			if (armed) {
				onConfirm();
			}
			widget.render();
		},
	});
}

/** One collapsible row (team, seat, role). Returns the body when it is open. */
function disclosure(page: IPage, parent: HTMLElement, id: string, title: string, paintSummary: (summary: HTMLElement) => void): HTMLElement | undefined {
	const { ui, widget } = page;
	const item = el(parent, 'li', 'set-item');
	item.setAttribute('data-testid', `knox-gui-org-set-${id}`);
	const open = ui.open.has(id);
	const head = el(item, 'button', 'set-item-head');
	head.type = 'button';
	head.setAttribute('aria-expanded', String(open));
	head.setAttribute('data-testid', `knox-gui-org-set-${id}-toggle`);
	icon(head, open ? 'chevron-down' : 'chevron-right', 12);
	el(head, 'span', 'mono set-item-title', title);
	paintSummary(head);
	widget.renderStore.add(DOM.addDisposableListener(head, 'click', () => {
		if (!ui.open.delete(id)) {
			ui.open.add(id);
		}
		widget.render();
		(widget.root.querySelector(`[data-testid="knox-gui-org-set-${id}-toggle"]`) as HTMLElement | null)?.focus();
	}));
	return open ? el(item, 'div', 'set-item-body') : undefined;
}

// ---------------------------------------------------------------------------

export function renderOrgSettings(widget: KnoxGuiWidget, parent: HTMLElement, state: IKnoxGuiState): void {
	const ui = uiOf(widget);
	const main = el(parent, 'div', 'set');
	main.setAttribute('data-testid', 'knox-gui-org-settings');
	// A repaint can remove the element the pointer went down on, so both ends are watched from outside it.
	widget.renderStore.add(DOM.addDisposableListener(widget.root, 'pointerdown', () => { ui.pointerDown = true; }, true));
	for (const type of ['pointerup', 'pointercancel']) {
		widget.renderStore.add(DOM.addDisposableListener(DOM.getWindow(widget.root), type, () => {
			ui.pointerDown = false;
			const held = ui.held.splice(0);
			if (held.length) {
				// After the click this pointerup is about to become.
				setTimeout(() => held.forEach(save => save()), 0);
			}
		}, true));
	}
	const banners = el(main, 'div', 'set-banners');
	const config = state.orgConfig;
	const settings = state.orgSettings;
	if (!config || !settings) {
		if (!state.orgConfigLoading) {
			if (state.orgConfigError) {
				el(banners, 'div', 'banner is-error', state.orgConfigError.message).setAttribute('role', 'alert');
				button(widget, main, { label: t(state, 'retry'), testId: 'knox-gui-org-set-retry', onClick: () => void widget.controller.loadOrgSettings() });
			}
			return;
		}
		el(main, 'div', 'empty', t(state, 'orgLoading')).setAttribute('role', 'status');
		return;
	}
	const page: IPage = { widget, state, ui, config, painted: new Set() };
	renderGeneral(page, main, settings);
	renderActions(page, main, settings);
	if (config.workspace) {
		renderLimits(page, main);
		renderCheckouts(page, main);
		renderRisk(page, main);
		renderModels(page, main);
		renderTeams(page, main);
		renderSeats(page, main);
	}
	renderRoles(page, main);
	renderRoadmap(page, main);
	renderScorecards(page, main);
	renderFiles(page, main);
	renderBanners(page, banners);
}

function renderBanners(page: IPage, parent: HTMLElement): void {
	const { state, config } = page;
	const banner = (kind: string, text: string, testId: string, role?: string) => {
		const b = el(parent, 'div', `banner is-${kind}`, text);
		b.setAttribute('data-testid', `knox-gui-org-set-${testId}`);
		if (role) {
			b.setAttribute('role', role);
		}
	};
	const error = state.orgConfigError;
	if (error && !(error.field && page.painted.has(error.field))) {
		banner('error', error.message, 'error', 'alert');
	}
	if (state.orgActionError) {
		banner('error', t(state, 'orgActionRefused', { reason: state.orgActionError }), 'action-error', 'alert');
	}
	if (state.orgConfigNotice) {
		banner('notice', state.orgConfigNotice, 'notice', 'status');
	}
	if (!config.workspace) {
		banner('warn', t(state, 'orgSetNoFolder'), 'no-folder');
	} else if (config.problem) {
		banner('warn', config.problem, 'problem');
	}
	if (config.errors.length) {
		banner('error', `${t(state, 'orgSetInvalid')}\n${config.errors.join('\n')}`, 'invalid', 'alert');
	}
	for (const warning of config.warnings.slice(0, 5)) {
		banner('warn', warning, 'warning');
	}
}

function renderGeneral(page: IPage, parent: HTMLElement, settings: IKnoxOrgHostSettings): void {
	const { widget, state, config } = page;
	const save = (patch: Partial<IKnoxOrgHostSettings>) => widget.controller.setOrgHostSettings(patch);
	const c = card(parent, t(state, 'orgSetGeneral'), 'general');
	toggle(page, c, 'enabled', t(state, 'orgSetEnabled'), t(state, 'orgSetEnabledHint'), settings.enabled, value => void save({ enabled: value }));
	const pinned = config.filePreset !== undefined && config.filePreset !== 'auto';
	const presetRow = row(page, c, 'preset', t(state, 'orgSetPreset'), pinned ? t(state, 'orgSetPresetPinned', { preset: config.filePreset ?? '' }) : t(state, 'orgSetPresetHint', { preset: config.preset }));
	select(page, presetRow, 'preset', ORG_PRESET_SETTINGS.map(value => ({ value, label: t(state, `orgSetPreset_${value}`) })), settings.preset, t(state, 'orgSetPreset'), value => void save({ preset: value }), pinned);
	if (pinned) {
		button(widget, presetRow, { label: t(state, 'orgSetPresetUnpin'), testId: 'knox-gui-org-set-preset-unpin', onClick: () => void edit(page, 'preset', { op: 'unset', path: ['preset'] }) });
	}
	const verify = row(page, c, 'verify', t(state, 'orgSetVerify'), t(state, 'orgSetVerifyHint'));
	textInput(page, verify, 'verify', settings.verifyCommand, t(state, 'orgSetVerify'), { placeholder: 'npm test', save: value => save({ verifyCommand: value }) });
	toggle(page, c, 'git-hosted', t(state, 'orgSetGitHosted'), t(state, 'orgSetGitHostedHint'), settings.gitHosted, value => void save({ gitHosted: value }));
	toggle(page, c, 'recipe-replay', t(state, 'orgSetRecipeReplay'), t(state, 'orgSetRecipeReplayHint'), settings.recipeReplay, value => void save({ recipeReplay: value }));
}

function renderActions(page: IPage, parent: HTMLElement, settings: IKnoxOrgHostSettings): void {
	const { widget, state, ui } = page;
	const board: IKnoxOrgBoard | undefined = state.orgBoard;
	const on = settings.enabled && board?.enabled === true && board.ok;
	const c = card(parent, t(state, 'orgSetActions'), 'actions', on ? undefined : t(state, 'orgSetActionsOff'));
	if (on && board) {
		const status = el(c, 'div', 'row');
		status.setAttribute('data-testid', 'knox-gui-org-set-status');
		chip(status, t(state, board.paused ? 'orgSetPaused' : 'orgSetRunning'), '');
		chip(status, t(state, 'orgChartSummary', { seats: board.seats.length, working: board.seats.filter(s => s.status === 'working').length }), '');
		chip(status, t(state, 'orgSetOpenEpics', { count: board.epics.filter(e => e.state === 'open').length }), '');
		chip(status, t(state, 'orgInboxCount', { count: board.inbox.length }), '');
	}
	const actions = el(c, 'div', 'row');
	const command = (id: string, labelKey: string, hintKey: string, testId: string, needsOn = true, tokens = '') =>
		button(widget, actions, { label: t(state, labelKey), title: t(state, hintKey), tokens, disabled: needsOn && !on, testId: `knox-gui-org-set-${testId}`, onClick: () => void widget.controller.runOrgCommand(id) });
	command(KNOX_OPEN_DEPARTMENT_COMMAND, 'orgOpenDepartment', 'orgSetOpenHint', 'open', false, 'is-primary');
	command('knox.org.setGoal', 'orgSetGoal', 'orgSetGoalHint', 'goal');
	command('knox.org.buildFromPrd', 'orgSetPrd', 'orgSetPrdHint', 'prd');
	command('knox.org.continue', 'orgSetContinue', 'orgSetContinueHint', 'continue');
	const paused = board?.paused === true;
	button(widget, actions, { label: t(state, paused ? 'orgResume' : 'orgPause'), disabled: !on || state.orgActionBusy, testId: 'knox-gui-org-set-pause', onClick: () => void widget.controller.runOrgAction({ action: paused ? 'resume' : 'pause' }) });
	command('knox.org.standDown', 'orgSetStandDown', 'orgSetStandDownHint', 'stand-down', true, 'is-danger');
	const share = el(c, 'div', 'row');
	el(share, 'span', 'muted', t(state, 'orgSetAudit'));
	const range = select(page, share, 'audit-range', ['all', '30', '7'].map(value => ({ value, label: t(state, `orgSetAudit_${value}`) })), ui.auditRange, t(state, 'orgSetAudit'), value => { ui.auditRange = value; });
	range.disabled = !on;
	button(widget, share, { icon: 'download', label: t(state, 'orgSetAuditExport'), title: t(state, 'orgSetAuditHint'), disabled: !on, testId: 'knox-gui-org-set-audit', onClick: () => void widget.controller.exportOrgAudit(ui.auditRange) });
	button(widget, share, { label: t(state, 'orgSetBundleExport'), title: t(state, 'orgSetBundleHint'), testId: 'knox-gui-org-set-bundle-export', onClick: () => void widget.controller.runOrgCommand('knox.team.export') });
	button(widget, share, { label: t(state, 'orgSetBundleImport'), title: t(state, 'orgSetBundleImportHint'), testId: 'knox-gui-org-set-bundle-import', onClick: () => void widget.controller.runOrgCommand('knox.team.import') });
}

function renderLimits(page: IPage, parent: HTMLElement): void {
	const { state, config } = page;
	const c = card(parent, t(state, 'orgSetLimits'), 'limits');
	numberRow(page, c, 'seats-in-flight', t(state, 'orgSetSeatsInFlight'), t(state, 'orgSetSeatsInFlightHint', { max: config.headcountCaps.seatsInFlight }), config.headcount.seatsInFlight, ['headcount', 'seatsInFlight']);
	numberRow(page, c, 'worktrees', t(state, 'orgSetWorktrees'), t(state, 'orgSetWorktreesHint', { max: config.headcountCaps.worktrees }), config.headcount.worktrees, ['headcount', 'worktrees']);
	numberRow(page, c, 'background', t(state, 'orgSetBackground'), t(state, 'orgSetBackgroundHint', { max: config.headcountCaps.background }), config.headcount.background, ['headcount', 'background']);
	numberRow(page, c, 'epic-tokens', t(state, 'orgSetEpicTokens'), t(state, 'orgSetEpicTokensHint'), config.epicTokens, ['budget', 'epicTokens']);
}

function renderCheckouts(page: IPage, parent: HTMLElement): void {
	const { state, config } = page;
	const c = card(parent, t(state, 'orgSetCheckouts'), 'checkouts', t(state, 'orgSetCheckoutsHint'));
	const setup = row(page, c, 'setup', t(state, 'orgSetSetup'), t(state, 'orgSetSetupHint'));
	textInput(page, setup, 'setup', config.worktree.setup ?? '', t(state, 'orgSetSetup'), { placeholder: 'npm run codegen', save: value => edit(page, 'setup', setOrUnset(['worktree', 'setup'], value)) });
	list(page, c, 'link', t(state, 'orgSetLink'), t(state, 'orgSetLinkHint'), config.worktree.link, ['worktree', 'link'], { placeholder: '.venv' });
	toggle(page, c, 'link-deps', t(state, 'orgSetLinkDeps'), t(state, 'orgSetLinkDepsHint'), config.worktree.linkDependencies, value => void edit(page, 'link-deps', { op: 'set', path: ['worktree', 'linkDependencies'], value }));
	toggle(page, c, 'checkpoint-trees', t(state, 'orgSetTrees'), t(state, 'orgSetTreesHint'), config.worktree.trees === 'checkpoint', value => void edit(page, 'checkpoint-trees', value ? { op: 'set', path: ['worktree', 'trees'], value: 'checkpoint' } : { op: 'unset', path: ['worktree', 'trees'] }));
}

function builtin(page: IPage, parent: HTMLElement, id: string, values: readonly string[]): void {
	if (!values.length) {
		return;
	}
	const items = el(parent, 'ul', 'set-list');
	const body = disclosure(page, items, id, t(page.state, 'orgSetBuiltin', { count: values.length }), () => { });
	if (body) {
		el(body, 'p', 'mono muted', values.join(', '));
	}
}

function renderRisk(page: IPage, parent: HTMLElement): void {
	const { state, config } = page;
	const c = card(parent, t(state, 'orgSetRisk'), 'risk');
	list(page, c, 'risky', t(state, 'orgSetRisky'), t(state, 'orgSetRiskyHint'), config.riskyPaths, ['riskyPaths'], { placeholder: 'src/billing/**' });
	builtin(page, c, 'builtin-risky', config.builtinRiskyPaths);
	const deps = config.dependencies;
	list(page, c, 'allow-licenses', t(state, 'orgSetAllow'), t(state, 'orgSetAllowHint'), deps.allowLicenses, ['dependencies', 'allowLicenses'], { placeholder: 'GPL-3.0-only' });
	builtin(page, c, 'builtin-allow', deps.builtinAllow);
	list(page, c, 'deny-licenses', t(state, 'orgSetDeny'), t(state, 'orgSetDenyHint'), deps.denyLicenses, ['dependencies', 'denyLicenses'], { placeholder: 'LGPL-*' });
	builtin(page, c, 'builtin-deny', deps.builtinDeny);
	toggle(page, c, 'audit-npm', t(state, 'orgSetAuditNpm'), t(state, 'orgSetAuditNpmHint'), deps.auditNpm, value => void edit(page, 'audit-npm', { op: 'set', path: ['dependencies', 'audit', 'npm'], value }));
	toggle(page, c, 'audit-cargo', t(state, 'orgSetAuditCargo'), t(state, 'orgSetAuditCargoHint'), deps.auditCargo, value => void edit(page, 'audit-cargo', { op: 'set', path: ['dependencies', 'audit', 'cargo'], value }));
}

function modelOptions(state: IKnoxGuiState, none: string): { value: string; label: string }[] {
	return [{ value: '', label: none }, ...state.models.map(m => ({ value: m.title, label: m.title }))];
}

function renderModels(page: IPage, parent: HTMLElement): void {
	const { state, config } = page;
	const c = card(parent, t(state, 'orgSetModels'), 'models', t(state, 'orgSetModelsHint'));
	const titles = state.models.map(m => m.title);
	const unknown = (value: string) => titles.length && !titles.includes(value) ? t(state, 'orgSetModelMissing') : undefined;
	for (const tier of ORG_SEAT_TIERS) {
		list(page, c, `models-${tier}`, t(state, 'orgTier', { tier: t(state, `orgSetTier_${tier}`) }), t(state, 'orgSetTierHint'), config.models[tier], ['models', tier], { choices: titles, unknown });
	}
	const items = el(c, 'ul', 'set-list');
	const pins = Object.keys(config.models.pins).length;
	const body = disclosure(page, items, 'pins', t(state, 'orgSetPins'), head => el(head, 'span', 'muted', t(state, 'orgSetPinsCount', { count: pins })));
	if (body) {
		for (const role of ORG_ROLE_IDS) {
			const field = `pin-${role}`;
			const control = row(page, body, field, t(state, `orgRole_${role}`));
			select(page, control, field, modelOptions(state, t(state, 'orgSetNoPin')), config.models.pins[role] ?? '', t(state, `orgRole_${role}`), value => void edit(page, field, setOrUnset(['models', 'pins', role], value)));
		}
	}
}

function presetNote(page: IPage, parent: HTMLElement, key: 'teams' | 'seats', fromFile: boolean): void {
	const { state, config } = page;
	const line = el(parent, 'div', 'row');
	el(line, 'span', 'muted', t(state, fromFile ? 'orgSetRowsFile' : 'orgSetRowsPreset', { preset: config.preset }));
	if (fromFile) {
		confirmButton(page, line, `reset-${key}`, t(state, 'orgSetReset'), t(state, 'orgSetResetConfirm'), () => void edit(page, key, { op: 'unset', path: [key] }));
	}
	fieldError(page, parent, key);
}

/** Add-row draft text, trimmed. */
function draft(page: IPage, field: string): string {
	return (page.ui.drafts.get(field) ?? '').trim();
}

function addRow(page: IPage, key: 'teams' | 'seats', value: Record<string, unknown>, fields: string[]): void {
	void edit(page, key, { op: 'add', path: [key], value }).then(ok => {
		if (ok) {
			fields.forEach(f => page.ui.drafts.delete(f));
			page.widget.render();
		}
	});
}

/** Rows are addressed by index, so a removed row must not leave its drafts and open state to the next one. */
function removeRow(page: IPage, key: 'teams' | 'seats', prefix: string, index: number): void {
	void edit(page, key, { op: 'unset', path: [key, index] }).then(ok => {
		if (ok) {
			for (const id of [...page.ui.open].filter(o => o.startsWith(`${prefix}-`))) {
				page.ui.open.delete(id);
			}
			for (const id of [...page.ui.drafts.keys()].filter(d => d.startsWith(`${prefix}-`))) {
				page.ui.drafts.delete(id);
			}
			page.widget.render();
		}
	});
}

function renderTeams(page: IPage, parent: HTMLElement): void {
	const { widget, state, config } = page;
	const c = card(parent, t(state, 'orgSetTeams'), 'teams', t(state, 'orgSetTeamsHint'));
	presetNote(page, c, 'teams', config.teamsFromFile);
	const items = el(c, 'ul', 'set-list');
	config.teams.forEach((team, index) => {
		const id = `team-${index}`;
		const body = disclosure(page, items, id, team.id, head => {
			el(head, 'span', '', team.name);
			el(head, 'span', 'muted', team.lead ? t(state, 'orgSetLedBy', { seat: team.lead }) : t(state, 'orgSetNoLead'));
		});
		if (!body) {
			return;
		}
		const path: KnoxOrgConfigPath = ['teams', index];
		const name = row(page, body, `${id}-name`, t(state, 'orgSetTeamName'));
		textInput(page, name, `${id}-name`, team.name, t(state, 'orgSetTeamName'), { save: value => edit(page, `${id}-name`, { op: 'set', path: [...path, 'name'], value }) });
		const lead = row(page, body, `${id}-lead`, t(state, 'orgSetLead'), t(state, 'orgSetLeadHint'));
		select(page, lead, `${id}-lead`, [{ value: '', label: t(state, 'orgNone') }, ...orgLeadCandidates(config, team.id).map(value => ({ value, label: value }))], team.lead ?? '', t(state, 'orgSetLead'), value => void edit(page, `${id}-lead`, setOrUnset([...path, 'lead'], value)));
		list(page, body, `${id}-owns`, t(state, 'orgSetOwns'), t(state, 'orgSetOwnsHint'), team.owns, [...path, 'owns'], { placeholder: 'src/server/**' });
		confirmButton(page, body, `${id}-remove`, t(state, 'orgSetRemoveTeam'), t(state, 'orgSetRemoveConfirm'), () => removeRow(page, 'teams', 'team', index));
	});
	const line = el(c, 'div', 'set-add');
	const add = () => {
		const id = draft(page, 'new-team-id');
		if (id) {
			addRow(page, 'teams', { id, name: draft(page, 'new-team-name') || id, owns: [] }, ['new-team-id', 'new-team-name']);
		}
	};
	textInput(page, line, 'new-team-id', '', t(state, 'orgSetTeamId'), { placeholder: t(state, 'orgSetTeamId'), enter: add });
	textInput(page, line, 'new-team-name', '', t(state, 'orgSetTeamName'), { placeholder: t(state, 'orgSetTeamName'), enter: add });
	button(widget, line, { icon: 'plus', label: t(state, 'orgSetAddTeam'), testId: 'knox-gui-org-set-add-team', onClick: add });
}

function seatTitle(seat: IKnoxOrgConfigSeat): string {
	const ids = orgSeatIds(seat);
	return ids.length > 1 ? `${ids[0]} … ${ids[ids.length - 1]}` : ids[0];
}

function renderSeats(page: IPage, parent: HTMLElement): void {
	const { widget, state, config, ui } = page;
	const c = card(parent, t(state, 'orgSetSeats'), 'seats', t(state, 'orgSetSeatsHint'));
	presetNote(page, c, 'seats', config.seatsFromFile);
	const charterOptions = config.charters.map(ch => ({ value: ch.name, label: ch.name }));
	const teamOptions = [{ value: '', label: t(state, 'orgNoTeam') }, ...config.teams.map(team => ({ value: team.id, label: team.name }))];
	const charters = new Map(config.charters.map(ch => [ch.name, ch]));
	const items = el(c, 'ul', 'set-list');
	config.seats.forEach((seat, index) => {
		const id = `seat-${index}`;
		const role = charters.get(seat.charter)?.role;
		const body = disclosure(page, items, id, seatTitle(seat), head => {
			el(head, 'span', '', role ? t(state, `orgRole_${role}`) : seat.charter);
			if (seat.team) {
				el(head, 'span', 'muted', config.teams.find(team => team.id === seat.team)?.name ?? seat.team);
			}
			if (seat.holder === 'human') {
				chip(head, t(state, 'orgHumanSeat'), '');
			}
			if (seat.onDemand) {
				chip(head, t(state, 'orgOnDemand'), '');
			}
			if (seat.background) {
				chip(head, t(state, 'orgBackground'), '');
			}
		});
		if (!body) {
			return;
		}
		const path: KnoxOrgConfigPath = ['seats', index];
		const set = (key: string, value: unknown) => edit(page, `${id}-${key}`, setOrUnset([...path, key], value));
		const pick = (key: string, label: string, hint: string | undefined, options: { value: string; label: string }[], value: string, onChange: (value: string) => void) =>
			select(page, row(page, body, `${id}-${key}`, label, hint), `${id}-${key}`, options, value, label, onChange);
		const text = (key: string, label: string, hint: string, value: string | number | undefined, numeric: boolean) =>
			textInput(page, row(page, body, `${id}-${key}`, label, hint), `${id}-${key}`, value === undefined ? '' : String(value), label, { numeric, save: next => set(key, numeric && /^\d+$/.test(next) ? Number(next) : next) });
		text('id', t(state, 'orgSetSeatId'), t(state, 'orgSetSeatIdHint'), seat.id, false);
		pick('charter', t(state, 'orgSetCharter'), t(state, 'orgSetCharterHint'), charterOptions, seat.charter, value => void set('charter', value));
		pick('team', t(state, 'orgSetTeam'), undefined, teamOptions, seat.team ?? '', value => void set('team', value));
		pick('tier', t(state, 'orgSetTier'), undefined, [{ value: '', label: t(state, 'orgSetFromRole') }, ...ORG_SEAT_TIERS.map(value => ({ value, label: t(state, `orgSetTier_${value}`) }))], seat.tier ?? '', value => void set('tier', value));
		pick('model', t(state, 'orgModel'), t(state, 'orgSetSeatModelHint'), modelOptions(state, t(state, 'orgSetFromRole')), seat.model ?? '', value => void set('model', value));
		pick('holder', t(state, 'orgSetHolder'), t(state, 'orgSetHolderHint'), [{ value: 'agent', label: t(state, 'orgSetHolder_agent') }, { value: 'human', label: t(state, 'orgSetHolder_human') }], seat.holder, value => void (value === 'human'
			? edit(page, `${id}-holder`, { op: 'set', path: [...path, 'holder'], value })
			// slaHours is for people only, so it goes with the person.
			: edit(page, `${id}-holder`, { op: 'unset', path: [...path, 'holder'] }, { op: 'unset', path: [...path, 'slaHours'] })));
		if (seat.holder === 'human') {
			text('slaHours', t(state, 'orgSetSla'), t(state, 'orgSetSlaHint'), seat.slaHours, true);
		}
		text('count', t(state, 'orgSetCount'), t(state, 'orgSetCountHint'), seat.count, true);
		text('budgetTokens', t(state, 'orgSetSeatBudget'), t(state, 'orgSetSeatBudgetHint'), seat.budgetTokens, true);
		toggle(page, body, `${id}-onDemand`, t(state, 'orgOnDemand'), t(state, 'orgSetOnDemandHint'), seat.onDemand, value => void set('onDemand', value || undefined));
		toggle(page, body, `${id}-background`, t(state, 'orgBackground'), t(state, 'orgSetSeatBackgroundHint'), seat.background, value => void set('background', value || undefined));
		confirmButton(page, body, `${id}-remove`, t(state, 'orgSetRemoveSeat'), t(state, 'orgSetRemoveConfirm'), () => removeRow(page, 'seats', 'seat', index));
	});
	const line = el(c, 'div', 'set-add');
	const add = () => {
		const charter = draft(page, 'new-seat-charter');
		if (charter) {
			const id = draft(page, 'new-seat-id');
			const team = draft(page, 'new-seat-team');
			addRow(page, 'seats', { ...(id ? { id } : {}), charter, ...(team ? { team } : {}) }, ['new-seat-id', 'new-seat-charter', 'new-seat-team']);
		}
	};
	textInput(page, line, 'new-seat-id', '', t(state, 'orgSetSeatId'), { placeholder: t(state, 'orgSetSeatId'), enter: add });
	select(page, line, 'new-seat-charter', [{ value: '', label: t(state, 'orgSetCharter') }, ...charterOptions], ui.drafts.get('new-seat-charter') ?? '', t(state, 'orgSetCharter'), value => ui.drafts.set('new-seat-charter', value));
	select(page, line, 'new-seat-team', teamOptions, ui.drafts.get('new-seat-team') ?? '', t(state, 'orgSetTeam'), value => ui.drafts.set('new-seat-team', value));
	button(widget, line, { icon: 'plus', label: t(state, 'orgSetAddSeat'), testId: 'knox-gui-org-set-add-seat', onClick: add });
}

function renderRole(page: IPage, body: HTMLElement, charter: IKnoxOrgConfigCharter): void {
	const { widget, state } = page;
	el(body, 'p', '', charter.description);
	const fact = (label: string, value: string) => {
		const line = el(body, 'p', 'set-fact');
		el(line, 'span', 'muted', label);
		el(line, 'span', 'mono', value);
	};
	fact(t(state, 'orgSetMay'), charter.authority.join(', ') || t(state, 'orgNone'));
	fact(t(state, 'orgSetWrites'), charter.readonly ? t(state, 'orgSetReadOnly') : charter.writeScope?.join(', ') || t(state, 'orgSetTicketScope'));
	fact(t(state, 'orgSetHeldBy'), charter.seats.join(', ') || t(state, 'orgNone'));
	if (charter.model) {
		fact(t(state, 'orgModel'), charter.model);
	}
	const actions = el(body, 'div', 'row');
	button(widget, actions, { icon: 'external-link', label: t(state, 'orgSetOpenFile'), testId: `knox-gui-org-set-role-${charter.name}-open`, onClick: () => widget.controller.openOrgFile(charter.uri) });
	if ((charter.origin === 'builtin' || charter.origin === 'global') && page.config.workspace) {
		button(widget, actions, { icon: 'square-pen', label: t(state, 'orgSetCustomize'), title: t(state, 'orgSetCustomizeHint'), testId: `knox-gui-org-set-role-${charter.name}-customize`, onClick: () => void widget.controller.customizeOrgCharter(charter.name) });
	}
}

function renderRoles(page: IPage, parent: HTMLElement): void {
	const { state, config } = page;
	const c = card(parent, t(state, 'orgSetRoles'), 'roles', t(state, 'orgSetRolesHint'));
	const items = el(c, 'ul', 'set-list');
	for (const charter of config.charters) {
		const body = disclosure(page, items, `role-${charter.name}`, charter.name, head => {
			el(head, 'span', '', t(state, `orgRole_${charter.role}`));
			chip(head, t(state, `orgSetOrigin_${charter.origin}`), '');
			if (charter.candidate) {
				chip(head, t(state, 'orgSetCandidate'), '', t(state, 'orgSetCandidateHint'));
			}
		});
		if (body) {
			renderRole(page, body, charter);
		}
	}
}

function renderRoadmap(page: IPage, parent: HTMLElement): void {
	const { state } = page;
	const roadmap = state.orgInsights?.roadmap;
	const c = card(parent, t(state, 'orgSetRoadmap'), 'roadmap', roadmap ? undefined : t(state, 'orgSetRoadmapNone'));
	if (!roadmap) {
		return;
	}
	el(c, 'p', '', roadmap.goal);
	el(c, 'p', 'muted', t(state, 'orgSetRoadmapPeriod', { start: formatOrgTime(roadmap.start).slice(0, 10), end: formatOrgTime(roadmap.end).slice(0, 10), spent: formatOrgTokens(roadmap.spentTokens), cap: roadmap.budgetTokens ? formatOrgTokens(roadmap.budgetTokens) : t(state, 'orgNone') }));
	const items = el(c, 'ul', 'set-list');
	for (const item of roadmap.items) {
		const li = el(items, 'li', 'row');
		el(li, 'span', '', item.title);
		el(li, 'span', 'muted', item.milestone);
		chip(li, item.epicId ? `${item.epicId} · ${item.state.replace(/_/g, ' ')}` : item.state.replace(/_/g, ' '), '');
	}
}

function renderScorecards(page: IPage, parent: HTMLElement): void {
	const { state } = page;
	const cards = state.orgInsights?.scorecards ?? [];
	const c = card(parent, t(state, 'orgSetScorecards'), 'scorecards', t(state, cards.length ? 'orgSetScorecardsHint' : 'orgLedgerEmpty'));
	if (!cards.length) {
		return;
	}
	const scroll = el(c, 'div', 'set-scroll');
	const table = el(scroll, 'table', 'table');
	const head = el(el(table, 'thead'), 'tr');
	for (const key of ['orgSeat', 'orgSetTickets', 'orgSetFirstPass', 'orgRedOracles', 'orgSetReopened', 'orgSetBounces', 'orgSetReverts', 'orgTokens']) {
		el(head, 'th', '', t(state, key)).setAttribute('scope', 'col');
	}
	const body = el(table, 'tbody');
	for (const s of cards) {
		const tr = el(body, 'tr');
		el(tr, 'th', 'mono', s.seat).setAttribute('scope', 'row');
		for (const value of [String(s.tickets), formatOrgRate(s.firstPass), formatOrgRate(s.redOracle), formatOrgRate(s.reopen), String(s.bounces), String(s.reverts), formatOrgTokens(s.tokens)]) {
			el(tr, 'td', 'num', value);
		}
	}
}

function renderFiles(page: IPage, parent: HTMLElement): void {
	const { widget, state, config } = page;
	const c = card(parent, t(state, 'orgSetFiles'), 'files');
	const fact = (label: string, value: string | undefined) => {
		if (value) {
			const line = el(c, 'p', 'set-fact');
			el(line, 'span', 'muted', label);
			el(line, 'span', 'mono', value);
		}
	};
	fact(t(state, 'orgSetFileOrg'), config.file.path);
	fact(t(state, 'orgSetFileRoles'), config.paths.rolesDir);
	fact(t(state, 'orgSetFileGlobalRoles'), config.paths.globalRolesDir);
	fact(t(state, 'orgSetFileAdr'), config.paths.adrDir);
	fact(t(state, 'orgSetFileState'), config.paths.stateDir);
	const actions = el(c, 'div', 'row');
	const uri = config.file.uri;
	if (uri) {
		button(widget, actions, config.file.exists
			? { icon: 'external-link', label: t(state, 'orgSetOpenYaml'), testId: 'knox-gui-org-set-open-yaml', onClick: () => widget.controller.openOrgFile(uri) }
			: { icon: 'plus', label: t(state, 'orgSetCreateYaml'), testId: 'knox-gui-org-set-create-yaml', onClick: () => void widget.controller.editOrgConfig([]).then(ok => ok && widget.controller.openOrgFile(uri)) });
	}
	button(widget, actions, { icon: 'refresh-cw', label: t(state, 'orgRefresh'), testId: 'knox-gui-org-set-refresh', onClick: () => void widget.controller.loadOrgSettings() });
	c.classList.add(...orgClasses('set-files').split(' '));
}
