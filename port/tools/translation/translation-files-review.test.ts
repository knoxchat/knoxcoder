import { expect, test } from 'bun:test';
import { filesInvariant } from './translation-files-review.ts';

const src = 'native/crates/app/src/';

test('workspace paths and setting values leave display labels in scope', () => {
	expect(filesInvariant(src + 'workbench/workspace_editing.rs', 'create_untitled_workspace', 'Workspaces')).toBe('workspace storage directory');
	expect(filesInvariant(src + 'workbench/workspace_editing.rs', 'create_untitled_workspace', 'Create Workspace')).toBeUndefined();
	expect(filesInvariant(src + 'workbench/workspace_editing.rs', 'show_menu', 'Workspaces')).toBeUndefined();
	expect(filesInvariant(src + 'other/workbench/workspace_editing.rs', 'create_untitled_workspace', 'Workspaces')).toBeUndefined();
	expect(filesInvariant(src + 'explorer.rs', 'file_sorter', 'default')).toBeDefined();
	expect(filesInvariant(src + 'explorer.rs', 'file_sorter', 'Default')).toBeUndefined();
});

test('SCM preserves provider inputs without excluding pane titles or localized hover messages', () => {
	expect(filesInvariant(src + 'workbench/scm_view.rs', 'scm_input_placeholder', '{0}')).toBeDefined();
	expect(filesInvariant(src + 'workbench/scm_view.rs', 'scm_input_placeholder', 'Message ({0} to commit)')).toBeUndefined();
	expect(filesInvariant(src + 'workbench/scm_view.rs', 'scm_changes_pane', 'Changes')).toBeUndefined();
	expect(filesInvariant(src + 'workbench/timeline_view.rs', 'timeline_menus', 'open')).toBeDefined();
	expect(filesInvariant(src + 'workbench/timeline_view.rs', 'timeline_menus', 'Open')).toBeUndefined();
	expect(filesInvariant(src + 'workbench/timeline_view.rs', 'timeline_pane', 'Timeline')).toBeUndefined();
});

test('search globs, file names and icon IDs are distinct from visible text', () => {
	expect(filesInvariant(src + 'search_editor.rs', 'suggest_file_name', 'Search')).toBeDefined();
	expect(filesInvariant(src + 'workbench/search_view.rs', 'search_view_pane', 'Search')).toBeUndefined();
	expect(filesInvariant(src + 'workbench/search_actions.rs', 'merge_search_pattern_if_not_exists', '{current}, {pattern}')).toBeDefined();
	expect(filesInvariant(src + 'workbench/search_view.rs', 'search_file_row', 'close')).toBeDefined();
	expect(filesInvariant(src + 'workbench/search_view.rs', 'search_file_row', 'Close')).toBeUndefined();
});

test('update tool options do not hide installation failures or dates', () => {
	expect(filesInvariant(src + 'update/install.rs', 'verify_signature', '--verify')).toBeDefined();
	expect(filesInvariant(src + 'update/install.rs', 'verify_signature', 'The update is not signed')).toBeUndefined();
	expect(filesInvariant(src + 'workbench/update_title_bar.rs', 'format_date', '%b %-d, %Y')).toBeUndefined();
});
