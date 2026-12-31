/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { $ } from '../../../../base/browser/dom.js';
import { IAction, toAction } from '../../../../base/common/actions.js';
import { mock } from '../../../../base/test/common/mock.js';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';
import { ICommandService } from '../../../commands/common/commands.js';
import { IContextKeyService } from '../../../contextkey/common/contextkey.js';
import { IContextMenuDelegate } from '../../../../base/browser/contextmenu.js';
import { IContextMenuMenuDelegate, IContextMenuService } from '../../../contextview/browser/contextView.js';
import { IKeybindingService } from '../../../keybinding/common/keybinding.js';
import { ITelemetryService } from '../../../telemetry/common/telemetry.js';
import { NullTelemetryServiceShape } from '../../../telemetry/common/telemetryUtils.js';
import { IMenu, IMenuItemHide, IMenuService, MenuId, MenuItemAction, SubmenuItemAction } from '../../common/actions.js';
import { IMenuWorkbenchToolBarOptions, IWorkbenchToolBarOptions, MenuWorkbenchToolBar, WorkbenchToolBar } from '../../browser/toolbar.js';
import { ActionViewItem } from '../../../../base/browser/ui/actionbar/actionViewItems.js';
import { Event } from '../../../../base/common/event.js';
import { IActionViewItemService } from '../../browser/actionViewItemService.js';
import { IInstantiationService } from '../../../instantiation/common/instantiation.js';

class TestTelemetryService extends NullTelemetryServiceShape {
	readonly events: { readonly name: string; readonly data: unknown }[] = [];

	override publicLog2(eventName?: string, data?: unknown): void {
		if (eventName) {
			this.events.push({ name: eventName, data });
		}
	}
}

class TestWorkbenchToolBar extends WorkbenchToolBar {
	async runAction(action: IAction): Promise<void> {
		await this.actionBar.actionRunner.run(action);
	}
}

suite('WorkbenchToolBar', () => {
	const disposables = ensureNoDisposablesAreLeakedInTestSuite();

	function createToolBar(telemetryService: ITelemetryService, options: IWorkbenchToolBarOptions): TestWorkbenchToolBar {
		const toolBar = new TestWorkbenchToolBar(
			$('div'),
			options,
			new class extends mock<IMenuService>() { }(),
			new class extends mock<IContextKeyService>() { }(),
			new class extends mock<IContextMenuService>() {
				override showContextMenu(): void { }
			}(),
			new class extends mock<IKeybindingService>() {
				override lookupKeybinding() { return undefined; }
			}(),
			new class extends mock<ICommandService>() { }(),
			telemetryService
		);
		return disposables.add(toolBar);
	}

	test('logs telemetry before an action disposes the toolbar', async () => {
		const telemetryService = new TestTelemetryService();
		const toolBar = createToolBar(telemetryService, { telemetrySource: 'testToolBar' });
		let eventsDuringRun: readonly { readonly name: string; readonly data: unknown }[] = [];
		const selfDisposingAction = toAction({
			id: 'selfDisposing',
			label: 'selfDisposing',
			run: () => {
				eventsDuringRun = telemetryService.events.slice();
				toolBar.dispose();
			}
		});
		toolBar.setActions([selfDisposingAction]);

		await toolBar.runAction(selfDisposingAction);

		const expectedEvents = [{
			name: 'workbenchActionExecuted',
			data: { id: 'selfDisposing', from: 'testToolBar' }
		}];
		assert.deepStrictEqual({
			eventsDuringRun,
			eventsAfterRun: telemetryService.events
		}, {
			eventsDuringRun: expectedEvents,
			eventsAfterRun: expectedEvents
		});
	});
});

suite('MenuWorkbenchToolBar', () => {
	const disposables = ensureNoDisposablesAreLeakedInTestSuite();
	const toolBarMenuId = new MenuId('MenuWorkbenchToolBarResetTest');
	const submenuId = new MenuId('MenuWorkbenchToolBarResetTestSubmenu');

	function resetFromContextMenu(options: IMenuWorkbenchToolBarOptions): (readonly MenuId[])[] | 'no Reset Menu' {
		const resetCalls: (readonly MenuId[])[] = [];
		let shownActions: readonly IAction[] = [];
		const contextKeyService = new class extends mock<IContextKeyService>() { }();
		const commandService = new class extends mock<ICommandService>() { }();
		const createHide = (isHidden: boolean): IMenuItemHide => ({
			hide: toAction({ id: 'hide', label: 'Hide', run() { } }),
			toggle: toAction({ id: 'toggle', label: 'Toggle', checked: !isHidden, run() { } }),
			isHidden,
			isModifiedFromDefault: isHidden,
		});
		const other = new MenuItemAction({ id: 'other', title: 'Other' }, undefined, undefined, createHide(false), undefined, contextKeyService, commandService);
		// Hidden while inlined, so its hidden state is stored under the submenu.
		const inlined = new MenuItemAction({ id: 'inlined', title: 'Inlined' }, undefined, undefined, createHide(true), undefined, contextKeyService, commandService);
		const submenu = new SubmenuItemAction({ title: 'Submenu', submenu: submenuId }, createHide(false), [inlined]);
		const toolBar = disposables.add(new MenuWorkbenchToolBar($('div'), toolBarMenuId, {
			...options,
			toolbarOptions: { shouldInlineSubmenu: action => action.actions.length <= 1 },
			actionViewItemProvider: (action, viewItemOptions) => new ActionViewItem(undefined, action, viewItemOptions),
		},
			new class extends mock<IMenuService>() {
				override createMenu(): IMenu { return { onDidChange: Event.None, dispose() { }, getActions: () => [['navigation', [other, submenu]]] }; }
				override resetHiddenStates(ids?: readonly MenuId[]): void { resetCalls.push(ids!); }
			}(),
			contextKeyService,
			new class extends mock<IContextMenuService>() {
				override showContextMenu(delegate: IContextMenuDelegate | IContextMenuMenuDelegate): void { shownActions = delegate.getActions?.() ?? []; }
			}(),
			new class extends mock<IKeybindingService>() {
				override lookupKeybinding() { return undefined; }
			}(),
			commandService,
			new TestTelemetryService(),
			new class extends mock<IActionViewItemService>() {
				override readonly onDidChange = Event.None;
				override lookUp() { return undefined; }
			}(),
			new class extends mock<IInstantiationService>() { }(),
		));
		toolBar.getItemElement(0)?.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true }));
		const resetAction = shownActions.find(a => a.id === 'resetThisMenu');
		resetAction?.run();
		return resetAction ? resetCalls : 'no Reset Menu';
	}

	test('Reset Menu also resets the hidden states of inlined submenus', () => {
		assert.deepStrictEqual({
			default: resetFromContextMenu({}),
			resetDisabled: resetFromContextMenu({ resetMenu: undefined }),
		}, {
			default: [[toolBarMenuId, submenuId]],
			resetDisabled: 'no Reset Menu',
		});
	});
});
