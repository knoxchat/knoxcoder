/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

/**
 * Settings → Department controller (ORG-170). VS Code settings go through the host, org.yaml and charters through
 * core, which refuses any edit that would not leave a valid org. The page shows what core answers.
 */

import { KnoxGuiRoute } from '../../../common/knoxGuiProtocol.js';
import { knoxGuiSettingsTab } from '../../../common/knoxGuiChrome.js';
import { parseOrgBoard } from '../../../common/knoxGuiOrg.js';
import { IKnoxOrgHostSettings, KnoxOrgConfigOp, orgAuditFrom, parseOrgConfig, parseOrgHostSettings, parseOrgInsights } from '../../../common/knoxGuiOrgSettings.js';
import type { KnoxGuiController } from '../../knoxGuiController.js';
import { knoxGuiT } from '../knoxGuiI18n.js';
import { asRecord } from './helpers.js';

function message(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

export function showsOrgSettings(controller: KnoxGuiController): boolean {
	const state = controller.store.state;
	return state.route === KnoxGuiRoute.Config && knoxGuiSettingsTab(state.settingsTab) === 'department';
}

/** Read everything the tab shows. Each part fails on its own. */
export async function loadOrgSettings(controller: KnoxGuiController): Promise<void> {
	controller.store.patch({ orgConfigLoading: true });
	const ask = async <T>(type: string, parse: (value: unknown) => T): Promise<T | undefined> => {
		try {
			return parse(await controller.messenger.request<unknown>(type, undefined));
		} catch {
			return undefined;
		}
	};
	const [settings, config, board, insights] = await Promise.all([
		ask('knox/orgSettings', parseOrgHostSettings),
		ask('org/config', parseOrgConfig),
		ask('org/board', parseOrgBoard),
		ask('org/insights', parseOrgInsights),
	]);
	const state = controller.store.state;
	controller.store.patch({
		orgSettings: settings ?? state.orgSettings,
		orgConfig: config ?? state.orgConfig,
		orgBoard: board ?? state.orgBoard,
		orgInsights: insights ?? state.orgInsights,
		orgConfigLoading: false,
		orgConfigError: config ?? state.orgConfig ? state.orgConfigError : { message: knoxGuiT(state.language, 'orgSetLoadFailed') },
	});
}

export async function setOrgHostSettings(controller: KnoxGuiController, patch: Partial<IKnoxOrgHostSettings>): Promise<boolean> {
	const before = controller.store.state.orgSettings;
	if (before) {
		controller.store.patch({ orgSettings: { ...before, ...patch }, orgConfigError: undefined });
	}
	try {
		const settings = parseOrgHostSettings(await controller.messenger.request<unknown>('knox/orgSettingsSet', patch));
		controller.store.patch({ orgSettings: settings });
		await loadOrgSettings(controller);
		return true;
	} catch (error) {
		controller.store.patch({ orgSettings: before, orgConfigError: { message: message(error) } });
		return false;
	}
}

/**
 * Edit org.yaml. Edits run one after another, each on the text the one before it left; `field` is where a refusal
 * is shown.
 */
export function editOrgConfig(controller: KnoxGuiController, ops: KnoxOrgConfigOp[], field?: string): Promise<boolean> {
	const next = controller.orgConfigQueue.then(async () => {
		const config = controller.store.state.orgConfig;
		if (!config) {
			return false;
		}
		try {
			const result = asRecord(await controller.messenger.request<unknown>('org/configSet', { hash: config.file.hash, ops }));
			const ok = result?.ok === true;
			controller.store.patch({
				orgConfig: parseOrgConfig(result?.config) ?? config,
				orgConfigError: ok ? undefined : { message: typeof result?.error === 'string' ? result.error : 'refused', field },
			});
			return ok;
		} catch (error) {
			controller.store.patch({ orgConfigError: { message: message(error), field } });
			return false;
		}
	});
	controller.orgConfigQueue = next;
	return next;
}

/** Copy a charter into the workspace and open it. */
export async function customizeOrgCharter(controller: KnoxGuiController, name: string): Promise<void> {
	try {
		const result = asRecord(await controller.messenger.request<unknown>('org/charterCustomize', { name }));
		const uri = typeof result?.uri === 'string' ? result.uri : undefined;
		controller.store.patch({
			orgConfig: parseOrgConfig(result?.config) ?? controller.store.state.orgConfig,
			orgConfigError: result?.ok === true ? undefined : { message: typeof result?.error === 'string' ? result.error : 'refused' },
		});
		if (uri) {
			openOrgFile(controller, uri);
		}
	} catch (error) {
		controller.store.patch({ orgConfigError: { message: message(error) } });
	}
}

export function openOrgFile(controller: KnoxGuiController, uri: string): void {
	controller.messenger.post('showFile', { filepath: uri });
}

/** A Department command from the palette (it asks for its own input and confirmation). */
export async function runOrgCommand(controller: KnoxGuiController, id: string): Promise<void> {
	try {
		await controller.commandService.executeCommand(id);
	} catch (error) {
		controller.store.patch({ orgConfigError: { message: message(error) } });
	}
	await loadOrgSettings(controller);
}

export async function exportOrgAudit(controller: KnoxGuiController, range: string): Promise<void> {
	const language = controller.store.state.language;
	try {
		const from = orgAuditFrom(range, Date.now());
		const result = asRecord(await controller.messenger.request<unknown>('org/auditExport', from === undefined ? {} : { from }));
		if (result?.ok === true) {
			controller.store.patch({ orgConfigError: undefined, orgConfigNotice: knoxGuiT(language, 'orgSetAuditDone', { count: Number(result.events) || 0, path: String(result.path ?? '') }) });
		} else {
			controller.store.patch({ orgConfigNotice: undefined, orgConfigError: { message: typeof result?.error === 'string' ? result.error : 'refused' } });
		}
	} catch (error) {
		controller.store.patch({ orgConfigNotice: undefined, orgConfigError: { message: message(error) } });
	}
}

/**
 * `org/update` while the tab is on screen. Updates come every few seconds during a run, and a patch repaints the
 * page, so nothing is patched unless something the tab shows has changed.
 */
export async function refreshOrgSettingsOnUpdate(controller: KnoxGuiController): Promise<void> {
	try {
		const [rawSettings, rawBoard] = await Promise.all([
			controller.messenger.request<unknown>('knox/orgSettings', undefined),
			controller.messenger.request<unknown>('org/board', undefined),
		]);
		const settings = parseOrgHostSettings(rawSettings);
		const board = parseOrgBoard(rawBoard);
		const state = controller.store.state;
		if (JSON.stringify(settings) !== JSON.stringify(state.orgSettings)) {
			await loadOrgSettings(controller);
			return;
		}
		const shown = (b: typeof board | undefined) => b && [b.enabled, b.ok, b.error, b.paused, b.inbox.length, b.cards.length, b.epics.filter(e => e.state === 'open').length, b.seats.filter(s => s.status === 'working').length].join('|');
		if (shown(board) !== shown(state.orgBoard)) {
			controller.store.patch({ orgBoard: board });
		}
	} catch {
		// keep what is on screen on a transient failure
	}
}
