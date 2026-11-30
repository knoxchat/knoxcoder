/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Department view controller (ORG-041 to ORG-047). Reads `org/board`, `org/artifact`, `org/ledger`; sends CEO actions
 * as `org/action`. Core runs every action through the workflow guards and answers `{ ok: false, error }` on a
 * refusal, which the view shows as a banner. The view never moves a ticket itself.
 */

import { emptyOrgBoard, IKnoxOrgTicketDiff, isOrgTabId, KnoxOrgCeoAction, KnoxOrgTabId, parseOrgBoard, parseOrgDetail, parseOrgLedger } from '../../../common/knoxGuiOrg.js';
import { KnoxGuiRoute } from '../../../common/knoxGuiProtocol.js';
import type { KnoxGuiController } from '../../knoxGuiController.js';
import { asRecord } from './helpers.js';
import { refreshOrgSettingsOnUpdate, showsOrgSettings } from './orgSettings.js';
import { knoxGuiT } from '../knoxGuiI18n.js';

/** Same id as `KNOX_OPEN_DEPARTMENT_COMMAND_ID` in knoxGuiActions.ts (not imported: that module registers actions). */
export const KNOX_OPEN_DEPARTMENT_COMMAND = 'workbench.action.knox.openDepartment';

export async function loadOrgBoard(controller: KnoxGuiController, options: { quiet?: boolean } = {}): Promise<void> {
	if (!options.quiet) {
		controller.store.patch({ orgLoading: true });
	}
	try {
		const board = parseOrgBoard(await controller.messenger.request<unknown>('org/board', undefined));
		// Turned off while Department mode was on: the composer no longer offers the mode, so leave it.
		controller.store.patch({ orgBoard: board, orgLoading: false, ...(board.enabled ? {} : { departmentMode: false }) });
		controller.onOrgInboxCount?.(board.enabled ? board.inbox.length : 0);
	} catch (error) {
		controller.store.patch({ orgBoard: emptyOrgBoard(true, error instanceof Error ? error.message : String(error)), orgLoading: false });
	}
}

export async function loadOrgLedger(controller: KnoxGuiController): Promise<void> {
	try {
		controller.store.patch({ orgLedger: parseOrgLedger(await controller.messenger.request<unknown>('org/ledger', undefined)) });
	} catch {
		controller.store.patch({ orgLedger: parseOrgLedger(undefined) });
	}
}

export function setOrgTab(controller: KnoxGuiController, tab: KnoxOrgTabId): void {
	if (!isOrgTabId(tab)) {
		return;
	}
	controller.store.patch({ orgTab: tab });
	if (tab === 'ledger') {
		void loadOrgLedger(controller);
	}
}

export async function openOrgArtifact(controller: KnoxGuiController, id: string): Promise<void> {
	controller.store.patch({ orgTicketDiff: undefined, orgSelectedId: id, orgDetailLoading: true, orgActionError: undefined });
	try {
		const detail = parseOrgDetail(await controller.messenger.request<unknown>('org/artifact', { id }));
		if (controller.store.state.orgSelectedId === id) {
			controller.store.patch({ orgDetail: detail, orgDetailLoading: false });
		}
	} catch {
		if (controller.store.state.orgSelectedId === id) {
			controller.store.patch({ orgDetail: undefined, orgDetailLoading: false });
		}
	}
}

/** ORG-194: two kept rounds of the open ticket side by side (0 = where it started). */
export async function showOrgTicketDiff(controller: KnoxGuiController, ticketId: string, from: number, to: number): Promise<void> {
	let shown: IKnoxOrgTicketDiff = { ticketId, from, to };
	controller.store.patch({ orgTicketDiff: shown });
	try {
		const r = asRecord(await controller.messenger.request<unknown>('org/ticketDiff', { ticketId, from, to }));
		shown = { ...shown, diff: typeof r?.diff === 'string' ? r.diff : undefined, truncated: r?.truncated === true, error: typeof r?.error === 'string' ? r.error : undefined };
	} catch (error) {
		shown = { ...shown, error: error instanceof Error ? error.message : String(error) };
	}
	const now = controller.store.state.orgTicketDiff;
	if (now && now.ticketId === ticketId && now.from === from && now.to === to) {
		controller.store.patch({ orgTicketDiff: shown });
	}
}

export function closeOrgArtifact(controller: KnoxGuiController): void {
	controller.store.patch({ orgTicketDiff: undefined, orgSelectedId: undefined, orgDetail: undefined, orgDetailLoading: false, orgActionError: undefined });
}

export function setOrgEpicFilter(controller: KnoxGuiController, epicId: string | undefined): void {
	controller.store.patch({ orgEpicFilter: epicId || undefined });
}

/** One CEO action. Refusals come back as data; the board and any open detail reload after a write. */
export async function runOrgAction(controller: KnoxGuiController, action: KnoxOrgCeoAction): Promise<boolean> {
	if (controller.store.state.orgActionBusy) {
		return false;
	}
	controller.store.patch({ orgActionBusy: true, orgActionError: undefined });
	let ok = false;
	try {
		const result = asRecord(await controller.messenger.request<unknown>('org/action', action));
		ok = result?.ok === true;
		controller.store.patch({ orgActionError: ok ? undefined : (typeof result?.error === 'string' ? result.error : 'refused') });
	} catch (error) {
		controller.store.patch({ orgActionError: error instanceof Error ? error.message : String(error) });
	} finally {
		controller.store.patch({ orgActionBusy: false });
	}
	await refreshOrg(controller);
	return ok;
}

/** `org/update`: refetch what is on screen (board always; detail and ledger when open). */
export async function refreshOrg(controller: KnoxGuiController): Promise<void> {
	const state = controller.store.state;
	await loadOrgBoard(controller, { quiet: true });
	if (state.orgSelectedId) {
		const id = state.orgSelectedId;
		try {
			const detail = parseOrgDetail(await controller.messenger.request<unknown>('org/artifact', { id }));
			if (controller.store.state.orgSelectedId === id) {
				controller.store.patch({ orgDetail: detail });
			}
		} catch {
			// keep the last detail on a transient failure
		}
	}
	if (state.route === KnoxGuiRoute.Department && state.orgTab === 'ledger') {
		await loadOrgLedger(controller);
	}
}

export function handleOrgUpdate(controller: KnoxGuiController): void {
	const state = controller.store.state;
	if (showsOrgSettings(controller)) {
		void refreshOrgSettingsOnUpdate(controller);
		return;
	}
	// Chat panes only keep the inbox badge fresh; the Department editor refreshes everything on screen. A pane that
	// knows the Department as off re-reads too: turning it on pushes an update (ORG-170).
	if (state.route === KnoxGuiRoute.Department || state.orgBoard) {
		void refreshOrg(controller);
	}
}

export function toggleDepartmentMode(controller: KnoxGuiController): void {
	controller.store.patch({ departmentMode: !controller.store.state.departmentMode });
}

/**
 * ORG-045: a Department-mode send. Core classifies by rule: L0 answers `fast_path` and the caller runs today's turn
 * unchanged (returns false). Otherwise the epic starts in the background and the assistant bubble says so (true).
 */
export async function routeToDepartment(controller: KnoxGuiController, text: string): Promise<boolean> {
	const state = controller.store.state;
	let result: Record<string, unknown> | undefined;
	try {
		result = asRecord(await controller.messenger.request<unknown>('org/run', {
			message: text,
			permissionMode: state.permissionMode,
			toolSettings: state.toolSettings,
		}));
	} catch (error) {
		result = { kind: 'error', error: error instanceof Error ? error.message : String(error) };
	}
	if (!result || result.kind === 'fast_path') {
		return false;
	}
	const last = controller.store.state.history.at(-1);
	const language = controller.store.state.language;
	const content = result.kind === 'started'
		? knoxGuiT(language, 'orgEpicRunning', { level: String(result.level ?? '') })
		: knoxGuiT(language, 'orgEpicFailed', { reason: typeof result.error === 'string' ? result.error : 'unknown' });
	if (last?.role === 'assistant') {
		controller.patchHistoryItem(last.id, { content });
	}
	if (result.kind === 'started') {
		void loadOrgBoard(controller, { quiet: true });
	}
	return true;
}

/** Open the Department editor on one ticket (chat ticket links, subagent card rows). */
export function openDepartmentTicket(controller: KnoxGuiController, id: string): void {
	if (controller.store.state.route === KnoxGuiRoute.Department) {
		void openOrgArtifact(controller, id);
		return;
	}
	void controller.commandService.executeCommand(KNOX_OPEN_DEPARTMENT_COMMAND, id);
}
