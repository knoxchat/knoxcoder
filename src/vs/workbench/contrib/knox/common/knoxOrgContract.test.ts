/*---------------------------------------------------------------------------------------------
 *  Copyright (c) KnoxStudio. All rights reserved.
 *  Licensed under the GNU GPL-3.0 License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { readFileSync } from 'fs';
import { join } from 'path';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';
import { ORG_BOARD_COLUMNS, ORG_PUSH_MESSAGE, ORG_REQUEST_MESSAGES } from './knoxGuiOrg.js';
import { KNOX_GUI_HOST_INBOUND, KNOX_GUI_HOST_OUTBOUND, KNOX_GUI_PATH_BY_ROUTE, KnoxGuiRoute, knoxGuiRouteFromPath } from './knoxGuiProtocol.js';
import { knoxGuiIsDedicatedEditor } from './knoxGuiState.js';

function repoFile(...parts: string[]): string {
	return readFileSync(join(process.cwd(), ...parts), 'utf8');
}

suite('Knox Department protocol contract (ORG-040)', () => {
	ensureNoDisposablesAreLeakedInTestSuite();

	const wire = repoFile('extensions/knox/src/core/protocol/org.ts');
	const core = repoFile('extensions/knox/src/core/protocol/core.ts');
	const pass = repoFile('extensions/knox/src/core/protocol/passThrough.ts');
	const handlers = repoFile('extensions/knox/src/core/core/org.ts');

	test('every request is a core protocol entry, a core handler, a pass-through, and a GUI outbound message', () => {
		for (const name of ORG_REQUEST_MESSAGES) {
			assert.ok(core.includes(`"${name}":`), `protocol/core.ts declares ${name}`);
			assert.ok(handlers.includes(`on("${name}"`), `core/org.ts handles ${name}`);
			assert.ok(pass.includes(`"${name}"`), `passThrough lists ${name}`);
			assert.ok((KNOX_GUI_HOST_OUTBOUND as readonly string[]).includes(name), `GUI outbound lists ${name}`);
		}
	});

	test('org/update is pushed core → webview and handled by the GUI', () => {
		assert.ok(repoFile('extensions/knox/src/core/protocol/webview.ts').includes(`"${ORG_PUSH_MESSAGE}":`));
		assert.ok(pass.includes(`"${ORG_PUSH_MESSAGE}"`));
		assert.ok((KNOX_GUI_HOST_INBOUND as readonly string[]).includes(ORG_PUSH_MESSAGE));
		assert.ok(repoFile('src/vs/workbench/contrib/knox/browser/gui/controller/inbound.ts').includes(`case '${ORG_PUSH_MESSAGE}':`));
	});

	test('the GUI mirror keeps the core board columns and CEO action names', () => {
		const columns = /ORG_BOARD_COLUMNS = \[([\s\S]*?)\] as const/.exec(wire)?.[1] ?? '';
		assert.deepStrictEqual([...columns.matchAll(/"([a-z_]+)"/g)].map(m => m[1]), [...ORG_BOARD_COLUMNS]);
		const coreActions = [...wire.matchAll(/action: "([a-zA-Z]+)"/g)].map(m => m[1]).sort();
		const gui = repoFile('src/vs/workbench/contrib/knox/common/knoxGuiOrg.ts');
		const guiActions = [...gui.matchAll(/action: '([a-zA-Z]+)'/g)].map(m => m[1]).sort();
		assert.deepStrictEqual([...new Set(guiActions)], [...new Set(coreActions)]);
	});

	test('CEO actions go through the workflow guards as the ceo actor (contract I-2)', () => {
		const board = repoFile('extensions/knox/src/core/org/board.ts');
		assert.ok(board.includes('transitionTicket(ctx.store, ctx.env'), 'moves use transitionTicket');
		assert.ok(board.includes('actor: CEO_ACTOR'));
		assert.ok(board.includes('checkTransition(facts, { to, actor: CEO_ACTOR })'), 'offered moves come from the guards');
		// The GUI never decides a move itself.
		const gui = ['controller/org.ts', 'widget/org/detail.ts', 'widget/org/inbox.ts', 'widget/org/board.ts']
			.map(f => repoFile('src/vs/workbench/contrib/knox/browser/gui', ...f.split('/'))).join('\n');
		assert.ok(!/TRANSITIONS|checkTransition|successors\(/.test(gui));
		assert.ok(repoFile('src/vs/workbench/contrib/knox/browser/gui/widget/org/detail.ts').includes('d.ceoTransitions'));
	});

	test('the view is off unless knoxchat.org.enabled (contract I-11)', () => {
		assert.ok(handlers.includes('resolveOrgSettings({ enabled: settings.orgEnabled'));
		assert.ok(repoFile('extensions/knox/src/host/VsCodeIde.ts').includes('orgEnabled: knox.get<boolean>("org.enabled") === true'));
	});

	test('Department mode: L0 is a rule check with no model call; seats are refused what the session would ask', () => {
		assert.ok(handlers.includes('classifyIntake(message, loaded.ctx.chart)'));
		assert.ok(handlers.indexOf('kind: "fast_path"') < handlers.indexOf('configHandler.loadConfig()'), 'fast path answers before any model is loaded');
		const host = repoFile('extensions/knox/src/core/org/host.ts');
		assert.ok(host.includes('isToolAutoApproved('));
		assert.ok(host.includes('permissionCheckedGate('));
	});

	test('Department editor route is dedicated and round-trips its path', () => {
		assert.strictEqual(KNOX_GUI_PATH_BY_ROUTE[KnoxGuiRoute.Department], '/department');
		assert.strictEqual(knoxGuiRouteFromPath('/department'), KnoxGuiRoute.Department);
		assert.ok(knoxGuiIsDedicatedEditor({ lockedRoute: KnoxGuiRoute.Department }));
		const contributions = repoFile('src/vs/workbench/contrib/knox/browser/knox.contributions.ts');
		assert.ok(contributions.includes('KnoxDepartmentEditorInputSerializer'));
		assert.ok(contributions.includes("import './media/knoxGuiOrg.css';"));
		assert.ok(repoFile('src/vs/workbench/contrib/knox/browser/knoxGuiActions.ts').includes("'workbench.action.knox.openDepartment'"));
	});

	test('seat rows share the jobs panel (ORG-046)', () => {
		assert.ok(repoFile('extensions/knox/src/core/protocol/agentJobs.ts').includes('"seat"'));
		assert.ok(repoFile('extensions/knox/src/core/tools/agentJobs.ts').includes('...listSeatJobs()'));
		assert.ok(repoFile('src/vs/workbench/contrib/knox/common/knoxGuiPanels.ts').includes("rec.kind === 'seat' ? 'seat'"));
	});
});
