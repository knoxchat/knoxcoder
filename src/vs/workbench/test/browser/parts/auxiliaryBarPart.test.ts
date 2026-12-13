/*---------------------------------------------------------------------------------------------
 *  Copyright (c) Microsoft Corporation. All rights reserved.
 *  Licensed under the MIT License. See License.txt in the project root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from 'assert';
import { $, append } from '../../../../base/browser/dom.js';
import { ensureNoDisposablesAreLeakedInTestSuite } from '../../../../base/test/common/utils.js';
import { createTestAuxiliaryBarPart } from './auxiliaryBarTestUtils.js';
import { isIMenuItem, MenuId, MenuRegistry } from '../../../../platform/actions/common/actions.js';
import { AuxiliaryBarMaximizedContext, AuxiliaryBarMaximizeHiddenContext, ChatPartEnabledContext, ChatPartVisibleContext } from '../../../common/contextkeys.js';
import '../../../browser/parts/auxiliarybar/auxiliaryBarActions.js';
import { DisposableStore, toDisposable } from '../../../../base/common/lifecycle.js';
import { generateUuid } from '../../../../base/common/uuid.js';
import { localize2 } from '../../../../nls.js';
import { SyncDescriptor } from '../../../../platform/instantiation/common/descriptors.js';
import { ContextKeyService } from '../../../../platform/contextkey/browser/contextKeyService.js';
import { IContextKeyService } from '../../../../platform/contextkey/common/contextkey.js';
import { IConfigurationService } from '../../../../platform/configuration/common/configuration.js';
import { TestConfigurationService } from '../../../../platform/configuration/test/common/testConfigurationService.js';
import { Registry } from '../../../../platform/registry/common/platform.js';
import { Extensions as ViewExtensions, IViewContainersRegistry, IViewDescriptor, IViewDescriptorService, IViewsRegistry, ViewContainerLocation } from '../../../common/views.js';
import { ViewDescriptorService } from '../../../services/views/browser/viewDescriptorService.js';
import { AuxiliaryBarPart } from '../../../browser/parts/auxiliarybar/auxiliaryBarPart.js';
import { workbenchInstantiationService } from '../workbenchTestServices.js';

import '../../../browser/media/part.css';
import '../../../contrib/modernUI/browser/media/padding.css';
import '../../../contrib/modernUI/browser/media/fontRamp.css';
import '../../../contrib/modernUI/browser/media/tabs.css';

suite('Auxiliary Bar - Knox chat chrome', () => {
	const store = ensureNoDisposablesAreLeakedInTestSuite();
	let root: HTMLElement;

	setup(() => {
		root = append(document.body, $('.monaco-workbench'));
	});

	teardown(() => root.remove());

	test('has no composite title, so Knox chat is not wrapped in a chat-icon tab', () => {
		const container = append(root, $('.part.auxiliarybar'));
		createTestAuxiliaryBarPart(container, store);
		assert.strictEqual(container.querySelector('.composite.title'), null);
		assert.strictEqual(container.querySelector('h2'), null);
		assert.strictEqual(container.querySelector('.composite-bar-container'), null);
	});
});

suite('Auxiliary Bar - Maximize action', () => {
	const store = ensureNoDisposablesAreLeakedInTestSuite();

	interface IState { readonly claim: boolean; readonly maximized: boolean; readonly chatPartEnabled: boolean; readonly chatPartVisible: boolean }

	const normal: IState = { claim: false, maximized: false, chatPartEnabled: false, chatPartVisible: false };

	/** Whether the title menu offers the toggle, and whether the maximize and toggle commands are enabled. */
	function availability(state: IState) {
		const contextKeyService = store.add(new ContextKeyService(new TestConfigurationService()));
		AuxiliaryBarMaximizeHiddenContext.bindTo(contextKeyService).set(state.claim);
		AuxiliaryBarMaximizedContext.bindTo(contextKeyService).set(state.maximized);
		ChatPartEnabledContext.bindTo(contextKeyService).set(state.chatPartEnabled);
		ChatPartVisibleContext.bindTo(contextKeyService).set(state.chatPartVisible);
		const item = MenuRegistry.getMenuItems(MenuId.AuxiliaryBarTitle).filter(isIMenuItem).find(i => i.command.id === 'workbench.action.toggleMaximizedAuxiliaryBar');
		const enabled = (id: string) => contextKeyService.contextMatchesRules(MenuRegistry.getCommand(id)?.precondition);
		return {
			menu: !!item && contextKeyService.contextMatchesRules(item.when),
			maximize: enabled('workbench.action.maximizeAuxiliaryBar'),
			toggle: enabled('workbench.action.toggleMaximizedAuxiliaryBar'),
		};
	}

	test('is offered normally, and when the chat part is only registered but not shown', () => {
		assert.deepStrictEqual({
			normal: availability(normal),
			registeredButHidden: availability({ ...normal, chatPartEnabled: true }),
		}, {
			normal: { menu: true, maximize: true, toggle: true },
			registeredButHidden: { menu: true, maximize: true, toggle: true },
		});
	});

	test('is not offered while the chat part is shown or the view container does not offer to maximize, except to restore while maximized', () => {
		assert.deepStrictEqual({
			chatPartVisible: availability({ ...normal, chatPartEnabled: true, chatPartVisible: true }),
			claim: availability({ ...normal, claim: true }),
			restoreWhileMaximized: availability({ ...normal, claim: true, chatPartEnabled: true, chatPartVisible: true, maximized: true }),
		}, {
			chatPartVisible: { menu: false, maximize: false, toggle: false },
			claim: { menu: false, maximize: false, toggle: false },
			restoreWhileMaximized: { menu: true, maximize: false, toggle: true },
		});
	});
});

suite('Auxiliary Bar - Auto-hide view container bar', () => {
	const store = ensureNoDisposablesAreLeakedInTestSuite();
	const viewContainersRegistry = Registry.as<IViewContainersRegistry>(ViewExtensions.ViewContainersRegistry);
	const viewsRegistry = Registry.as<IViewsRegistry>(ViewExtensions.ViewsRegistry);

	class AutoHideAuxiliaryBarPart extends AuxiliaryBarPart {
		get compositeBarShown(): boolean {
			return this.shouldShowCompositeBar();
		}
	}

	function registerContainerWithView() {
		const id = `test.autoHide.${generateUuid()}`;
		// eslint-disable-next-line local/code-no-any-casts
		const container = viewContainersRegistry.registerViewContainer({ id, title: localize2('test', 'test'), ctorDescriptor: new SyncDescriptor(<any>{}) }, ViewContainerLocation.AuxiliaryBar);
		// eslint-disable-next-line local/code-no-any-casts
		const views: IViewDescriptor[] = [{ id: `${id}.view`, name: localize2('view', 'view'), ctorDescriptor: new SyncDescriptor(<any>{}) }];
		viewsRegistry.registerViews(views, container);
		store.add(toDisposable(() => {
			viewsRegistry.deregisterViews(views, container);
			viewContainersRegistry.deregisterViewContainer(container);
		}));
	}

	function createPartFactory(parts: DisposableStore) {
		const instantiationService = workbenchInstantiationService({}, store);
		instantiationService.stub(IContextKeyService, store.add(instantiationService.createInstance(ContextKeyService)));
		instantiationService.stub(IViewDescriptorService, store.add(instantiationService.createInstance(ViewDescriptorService)));
		return (location: string, autoHide: boolean) => {
			instantiationService.stub(IConfigurationService, new TestConfigurationService({ workbench: { activityBar: { location, autoHide } } }));
			return parts.add(instantiationService.createInstance(AutoHideAuxiliaryBarPart));
		};
	}

	test('never shows the composite bar: Knox is the exclusive secondary side bar view', () => {
		const parts = store.add(new DisposableStore());
		const createPart = createPartFactory(parts);
		registerContainerWithView();
		const single = ['default', 'top', 'bottom', 'hidden'].map(location => createPart(location, true).compositeBarShown);
		const withoutAutoHide = createPart('default', false).compositeBarShown;

		parts.clear();
		registerContainerWithView();
		const several = ['default', 'top', 'bottom', 'hidden'].map(location => createPart(location, true).compositeBarShown);

		assert.deepStrictEqual({ single, withoutAutoHide, several }, {
			single: [false, false, false, false],
			withoutAutoHide: false,
			several: [false, false, false, false],
		});
	});
});
