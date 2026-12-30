import { expect, test } from 'bun:test';
import { editorInvariant } from './translation-editor-review.ts';

const app = 'native/crates/app/src/';

test('editor command ID parts leave the same words on buttons in scope', () => {
	const file = app + 'workbench/editor_groups.rs';
	expect(editorInvariant(file, 'register_editor_group_actions', 'First')).toBe('editor group command ID component');
	expect(editorInvariant(file, 'register_editor_group_actions', 'Focus First Editor Group')).toBeUndefined();
	expect(editorInvariant(file, 'toolbar', 'First')).toBeUndefined();
	expect(editorInvariant(app + 'editor_groups.rs', 'register_editor_group_actions', 'First')).toBeUndefined();
});

test('native webview commands and HTTP responses are scoped to their protocol handlers', () => {
	expect(editorInvariant(app + 'webview/linux.rs', 'edit_command', 'Copy')).toBe('WebKit editing command');
	expect(editorInvariant(app + 'webview/linux.rs', 'edit_command', 'Copy Link')).toBeUndefined();
	expect(editorInvariant(app + 'webview.rs', 'reason', 'Not Found')).toBe('HTTP status reason phrase');
	expect(editorInvariant(app + 'webview.rs', 'find', 'Not Found')).toBeUndefined();
});

test('RPC method checks leave notebook errors, toolbar actions and placeholders visible', () => {
	const file = app + 'workbench/notebooks.rs';
	expect(editorInvariant(file, 'handle_notebook_request', '$tryOpenNotebook')).toBe('extension host RPC method');
	expect(editorInvariant(file, 'handle_notebook_request', 'Missing viewType')).toBeUndefined();
	expect(editorInvariant(file, 'handle_notebook_request', '$1')).toBeUndefined();
	expect(editorInvariant(app + 'workbench/notebook_editor.rs', 'cells_undo_label', 'Insert Cell')).toContain('cellEdit.ts');
	expect(editorInvariant(app + 'workbench/notebook_editor.rs', 'notebook_toolbar', 'Insert Cell')).toBeUndefined();
});

test('template markup and configuration strings do not absorb labels or diagnostics', () => {
	expect(editorInvariant(app + 'workbench/snippet_actions.rs', 'global_snippets_template', '\t// Example:')).toContain('configureSnippets.ts');
	expect(editorInvariant(app + 'workbench/snippet_actions.rs', 'global_snippets_template', 'Invalid file name')).toBeUndefined();
	expect(editorInvariant(app + 'workbench/media_preview.rs', 'page', '{{error_message}}')).toContain('template');
	expect(editorInvariant(app + 'workbench/media_preview.rs', 'page', 'An error occurred')).toBeUndefined();
	expect(editorInvariant(app + 'workbench/editor_view.rs', 'tab', 'tab-action-{index}')).toBe('editor element ID');
	expect(editorInvariant(app + 'workbench/editor_view.rs', 'tab', 'Close')).toBeUndefined();
});
