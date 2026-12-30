import { expect, test } from 'bun:test';
import { extensionsInvariant } from './translation-extensions-review.ts';

const app = 'native/crates/app/src/';
const workbench = app + 'workbench/';

test('only the English CLI diagnostic is excluded from window translation coverage', () => {
	const text = 'Installing extensions...';
	expect(extensionsInvariant(app + 'cli_process.rs', 'install_extensions', text)).toContain('English extension CLI');
	expect(extensionsInvariant(workbench + 'extension_management.rs', 'install_extensions', text)).toBeUndefined();
	expect(extensionsInvariant(app + 'cli_process.rs', 'install_extensions', 'Retry')).toBeUndefined();
	expect(extensionsInvariant(app + 'cli_process.rs', 'install_gallery', '{error:#}\n{USE_ID}')).toContain('CLI');
});

test('extension filter syntax and command IDs do not swallow store labels', () => {
	expect(extensionsInvariant(app + 'extensions_model.rs', 'is_enabled_extensions_query', '(?i)@enabled')).toContain('regular expression');
	expect(extensionsInvariant(workbench + 'extensions_view.rs', 'visible_views', '@builtin category:"programming languages"')).toContain('search syntax');
	const list = workbench + 'extensions_list_view.rs';
	expect(extensionsInvariant(list, 'extensions_filter_actions', 'extensions.sort.{id}')).toContain('command ID');
	expect(extensionsInvariant(list, 'extensions_filter_actions', 'Store')).toBeUndefined();
	expect(extensionsInvariant(list, 'extensions_pane_body', 'retry-store-{store}')).toContain('button ID');
	for (const text of ['Retry', 'Manage Stores', "{name}: couldn't connect."]) {
		expect(extensionsInvariant(list, 'extensions_pane_body', text)).toBeUndefined();
	}
});

test('the folder a checkout run scans is a path, not a label', () => {
	expect(extensionsInvariant(app + 'main.rs', 'scan_system_extensions', '/../../../extensions/builtin')).toContain('bootstrap path');
});

test('upstream literal version badge differs from the localized version picker', () => {
	expect(extensionsInvariant(workbench + 'extension_editor.rs', 'extension_editor_header', 'pre-release')).toContain('version badge');
	expect(extensionsInvariant(workbench + 'extension_management.rs', 'version_pick', 'pre-release')).toBeUndefined();
	expect(extensionsInvariant(workbench + 'extension_management.rs', 'version_pick', ' ({pre_release})')).toContain('parentheses');
	expect(extensionsInvariant(workbench + 'extension_editor.rs', 'additional_details', '{} (disabled)')).toBeUndefined();
});

test('schema and diagnostic substitutions preserve real error messages for review', () => {
	const features = workbench + 'extension_features.rs';
	expect(extensionsInvariant(features, 'default_value', 'array')).toContain('Schema');
	expect(extensionsInvariant(features, 'feature_cell', 'array')).toBeUndefined();
	expect(extensionsInvariant(workbench + 'extension_management.rs', 'register_extension_management_commands', "Extension '{id}' is not installed.")).toContain('replaced');
	expect(extensionsInvariant(workbench + 'extension_management.rs', 'run_extension_jobs', 'The extension host is not running.')).toBeUndefined();
	expect(extensionsInvariant(workbench + 'extensions_view.rs', 'check_for_updates_and_notify', '{count} extensions have updates available.')).toBeUndefined();
});
