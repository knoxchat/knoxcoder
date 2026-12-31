/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../../base/test/common/utils.js';
import { DisablementReason, State, UpdateType } from '../../../../../platform/update/common/update.js';
import { getUpdateModalKind, knoxModalHandlesIdleResult, shouldKeepUpdateModal, shouldOpenUpdateModal } from '../../common/updateModalState.js';

suite('Knox update modal state', () => {
	ensureNoDisposablesAreLeakedInTestSuite();

	const update = { version: '52e691f', productVersion: '2.3.4', url: 'https://github.com/knoxchat/knoxcoder/releases/download/v2.3.4/KnoxCoder-2.3.4-darwin-arm64.zip' };

	test('maps GitHub check results onto Knox modal kinds, not VS Code idle-only UI', () => {
		assert.strictEqual(getUpdateModalKind(State.CheckingForUpdates(true)), 'checking');
		assert.strictEqual(getUpdateModalKind(State.AvailableForDownload(update)), 'available');
		assert.strictEqual(getUpdateModalKind(State.Idle(UpdateType.Archive, 'The server sent an invalid response.')), 'error');
		assert.strictEqual(getUpdateModalKind(State.Idle(UpdateType.Archive, undefined, true)), 'upToDate');
		assert.strictEqual(getUpdateModalKind(State.Idle(UpdateType.Archive)), undefined);
	});

	test('opens on an explicit Check for Updates so the Knox modal owns the spinner', () => {
		assert.strictEqual(shouldOpenUpdateModal(State.CheckingForUpdates(true), {
			showModal: true,
			dismissedVersions: new Set(),
		}), true);
		assert.strictEqual(shouldOpenUpdateModal(State.CheckingForUpdates(false), {
			showModal: true,
			dismissedVersions: new Set(),
		}), false);
	});

	test('opens when a GitHub version is waiting and stays closed after Skip / Later', () => {
		const available = State.AvailableForDownload(update);
		assert.strictEqual(shouldOpenUpdateModal(available, {
			showModal: true,
			dismissedVersions: new Set(),
		}), true);
		assert.strictEqual(shouldOpenUpdateModal(available, {
			showModal: true,
			skippedVersion: '2.3.4',
			dismissedVersions: new Set(),
		}), false);
		assert.strictEqual(shouldOpenUpdateModal(available, {
			showModal: true,
			dismissedVersions: new Set(['2.3.4']),
		}), false);
		assert.strictEqual(shouldOpenUpdateModal(available, {
			showModal: false,
			dismissedVersions: new Set(),
		}), false);
	});

	test('does not auto-open on idle error; the explicit check already opened the modal', () => {
		assert.strictEqual(shouldOpenUpdateModal(State.Idle(UpdateType.Archive, 'invalid response'), {
			showModal: true,
			dismissedVersions: new Set(),
		}), false);
		assert.strictEqual(shouldKeepUpdateModal(State.Idle(UpdateType.Archive, 'invalid response')), true);
		assert.strictEqual(shouldKeepUpdateModal(State.Idle(UpdateType.Archive, undefined, true)), true);
		assert.strictEqual(shouldKeepUpdateModal(State.Idle(UpdateType.Archive)), false);
		assert.strictEqual(shouldKeepUpdateModal(State.Disabled(DisablementReason.NotBuilt)), false);
	});

	test('Knox modal owns idle error and up-to-date so the VS Code tooltip stays closed', () => {
		assert.strictEqual(knoxModalHandlesIdleResult(true, State.Idle(UpdateType.Archive, 'invalid response')), true);
		assert.strictEqual(knoxModalHandlesIdleResult(true, State.Idle(UpdateType.Archive, undefined, true)), true);
		assert.strictEqual(knoxModalHandlesIdleResult(false, State.Idle(UpdateType.Archive, 'invalid response')), false);
		assert.strictEqual(knoxModalHandlesIdleResult(true, State.Idle(UpdateType.Archive)), false);
	});
});
