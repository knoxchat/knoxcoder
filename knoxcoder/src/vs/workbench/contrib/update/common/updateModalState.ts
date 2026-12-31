/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import { IUpdate, State, StateType } from '../../../../platform/update/common/update.js';

export const SHOW_MODAL_SETTING = 'update.showModal';

/** What the Knox update modal is showing. `undefined` means the modal should not be visible. */
export type UpdateModalKind =
	| 'checking'
	| 'available'
	| 'busy'
	| 'downloaded'
	| 'ready'
	| 'error'
	| 'upToDate';

const ACTIONABLE_KINDS: readonly UpdateModalKind[] = ['available', 'downloaded', 'ready'];

export function getUpdateFromState(state: State): IUpdate | undefined {
	switch (state.type) {
		case StateType.AvailableForDownload:
		case StateType.Downloading:
		case StateType.Downloaded:
		case StateType.Updating:
		case StateType.Ready:
		case StateType.Overwriting:
		case StateType.Restarting:
			return state.update;
		default:
			return undefined;
	}
}

export function getUpdateVersion(state: State): string | undefined {
	const update = getUpdateFromState(state);
	return update ? update.productVersion ?? update.version : undefined;
}

export function getUpdateModalKind(state: State): UpdateModalKind | undefined {
	switch (state.type) {
		case StateType.CheckingForUpdates:
			return 'checking';
		case StateType.AvailableForDownload:
			return 'available';
		case StateType.Downloading:
		case StateType.Updating:
		case StateType.Overwriting:
			return 'busy';
		case StateType.Downloaded:
			return 'downloaded';
		case StateType.Ready:
			return 'ready';
		case StateType.Idle:
			if (state.error) {
				return 'error';
			}
			if (state.notAvailable) {
				return 'upToDate';
			}
			return undefined;
		default:
			return undefined;
	}
}

export function shouldKeepUpdateModal(state: State): boolean {
	return getUpdateModalKind(state) !== undefined;
}

/**
 * Whether to open the Knox modal for this state. Explicit Check for Updates
 * opens on `checking` so the result (available, error, or up to date) can
 * replace the spinner. Background checks only open when a version is waiting.
 */
export function shouldOpenUpdateModal(
	state: State,
	options: { showModal: boolean; skippedVersion?: string; dismissedVersions: ReadonlySet<string> },
): boolean {
	if (options.showModal === false) {
		return false;
	}

	const kind = getUpdateModalKind(state);
	if (kind === 'checking') {
		return state.type === StateType.CheckingForUpdates && state.explicit;
	}

	if (!kind || !ACTIONABLE_KINDS.includes(kind)) {
		return false;
	}

	const version = getUpdateVersion(state);
	if (!version) {
		return false;
	}

	return !options.dismissedVersions.has(version) && options.skippedVersion !== version;
}

/** True when the VS Code title-bar tooltip / info dialog should stay out of the way. */
export function knoxModalHandlesIdleResult(showModal: boolean, state: State): boolean {
	if (showModal === false) {
		return false;
	}

	const kind = getUpdateModalKind(state);
	return kind === 'error' || kind === 'upToDate';
}
