import { expect, test } from 'bun:test';
import { shellInvariant } from './translation-shell-review.ts';

const app = 'native/crates/app/src/';

test('a schema or keyboard identifier does not exclude matching UI labels', () => {
	expect(shellInvariant(app + 'policy.rs', 'definition_type', 'string')).toBe('JSON Schema type token');
	expect(shellInvariant(app + 'policy.rs', 'definition_type', 'Invalid policy')).toBeUndefined();
	expect(shellInvariant(app + 'system_wide_keybindings/linux.rs', 'xdg_trigger', 'Next')).toBe('XDG global shortcut trigger');
	expect(shellInvariant(app + 'system_wide_keybindings/linux.rs', 'button', 'Next')).toBeUndefined();
	expect(shellInvariant('other/system_wide_keybindings/linux.rs', 'xdg_trigger', 'Next')).toBeUndefined();
});

test('menu conditions leave surrounding labels and unknown sources in the inventory', () => {
	const menu = (text: string) => shellInvariant(app + 'menus.rs', 'build_workbench_menus', text);
	expect(menu('!focusedSessionIsAttach && terminateDebuggeeSupported')).toBe('menu or view context key expression');
	expect(menu("config.files.autoSave != 'off'")).toBeDefined();
	for (const text of ['Stop', 'View as List', 'Save && Close...', 'View && Edit', 'save && close', 'Delete Permanently']) {
		expect(menu(text)).toBeUndefined();
	}
	expect(shellInvariant(app + 'other.rs', 'build_workbench_menus', '!isWeb')).toBeUndefined();
});

test('only Markdown links composed from placeholders are syntax', () => {
	const welcome = (text: string) => shellInvariant(app + 'workbench/views_welcome.rs', 'workbench_contents', text);
	expect(welcome('[{open}](command:workbench.action.files.openFolder)')).toBeDefined();
	expect(welcome('[Open](command:workbench.action.files.openFolder)')).toBeUndefined();
	expect(welcome('No folder is open')).toBeUndefined();
});

test('extension RPC identifiers and element selectors only apply in reviewed declarations', () => {
	const tree = app + 'workbench/tree_view.rs';
	expect(shellInvariant(tree, 'fetch_tree_children', '$getChildren')).toBe('extension host RPC method');
	expect(shellInvariant(tree, 'fetch_tree_children', 'No children')).toBeUndefined();
	expect(shellInvariant(tree, 'tree_row', '$getChildren')).toBeUndefined();
	expect(shellInvariant(tree, 'tree_row', 'tree-row-{handle}')).toBeDefined();
	expect(shellInvariant(tree, 'fetch_tree_children', 'tree-row-{handle}')).toBeUndefined();
	expect(shellInvariant(tree, 'tree_row', 'Open {handle}')).toBeUndefined();
});

test('technical syntax does not exclude dialog text, status messages or nested markup', () => {
	expect(shellInvariant(app + 'contextkey.rs', 'serialize', "{key} not in '{value_key}'")).toBeDefined();
	expect(shellInvariant(app + 'shell_env.rs', 'shell_command', 'printf {mark}; env -0; printf {mark}')).toBeDefined();
	expect(shellInvariant(app + 'shell_env.rs', 'shell_command', 'Unable to resolve your shell environment')).toBeUndefined();
	const keyboard = app + 'workbench/keyboard.rs';
	expect(shellInvariant(keyboard, 'finish_dispatch', '+ Invoking command {command}.')).toBeDefined();
	expect(shellInvariant(keyboard, 'finish_dispatch', 'The key combination ({}, {}) is not a command.')).toBeUndefined();
	const markup = app + 'workbench/markdown_document.rs';
	expect(shellInvariant(markup, 'render_markdown_document', '<img{src} alt="{}"{title}>')).toBeDefined();
	expect(shellInvariant(markup, 'render_markdown_document', '<img{src} alt="Missing image"{title}>')).toBeUndefined();
	expect(shellInvariant(app + 'workbench/welcome_page.rs', 'welcome_recent_list', '\u00a0to start.')).toBeUndefined();
});
