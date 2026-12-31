// The same text can be a CLI diagnostic, a manifest token or a localized action.
// Compare the owning declaration as well as the value, including spaces in query syntax.
const app = 'native/crates/app/src/';

export function extensionsInvariant(file: string, symbol: string, english: string): string | undefined {
	if (!file.startsWith(app)) return;
	const path = file.slice(app.length);
	const matches = (syntax: RegExp, reason: string) => syntax.test(english) ? reason : undefined;

	// src/cli.ts resolves English NLS before vs/code/node/cli.ts imports cliProcessMain.
	// Keep the window's install/uninstall commands in scope.
	if (path === 'cli_process.rs' && /^(list_extensions|install_extensions|install_vsix|install_gallery|update_extensions|uninstall_extensions)$/.test(symbol)) {
		return matches(/^(?:Possible Categories: |Invalid category please enter |Installing extensions\.\.\.|Failed Installing Extensions: |A newer version of extension '|Extension '|Updating the extension '|Installing extension '|Error while installing extension |\{error:#\}\n\{USE_ID\}|No extension to update|Updating extensions: |Uninstalling \{id\})/, 'English extension CLI output per src/cli.ts');
	}
	if (path === 'extensions_model.rs') {
		if (/^is_\w+_query$/.test(symbol) && /^\(\?i\)\^?(?:\\s\*)?@/.test(english)) return 'extension filter regular expression';
		if (['SORT', 'STORE', 'CATEGORY', 'UNSUPPORTED'].includes(symbol) && /^(?:@sort:|\(\?i\)@store:|\\bcategory:|\(\?i\)\^\\s\*@workspaceUnsupported)/.test(english)) return 'extension query parser pattern';
		if (['store_filter', 'fmt', 'normalized_query', 'to_specific_workspace_unsupported_query'].includes(symbol)) {
			return matches(/^(?:@store:"\{name\}"|@sort:\{\}|@category|@tag:|@ext:|@featured|@workspaceUnsupported:\{qualifier\}|\(\?i\)@workspaceUnsupported(?:\(:\{qualifier\}\)\?\(\\s\|\$\))?)$/, 'extension search syntax');
		}
	}
	switch (path + '#' + symbol) {
		case 'cli_process.rs#is_vsix':
			return matches(/^\.vsix$/, 'extension package suffix');
		case 'extension_host_start.rs#exthost_entry':
		case 'main.rs#scan_system_extensions':
			return matches(/^(?:CARGO_MANIFEST_DIR|VSCODE_GPUI_EXTENSIONS|\/\.\.\/\.\.\/\.\.\/(?:extensions\/builtin|out-exthost\/bootstrap-exthost\.js))$/, 'extension bootstrap path or environment key');
		case 'extension_host_start.rs#spawn_extension_host':
		case 'extension_host_start.rs#run_extension_host':
			if (english === 'User/globalStorage') return 'extension storage path';
			if (/^\$(?:acceptStaticEntries|test_latency)$/.test(english)) return 'extension host RPC method';
			return matches(/^(?:\{(?:TESTS_EXIT|ACTIVATED|HANDSHAKE|FAILED)_PREFIX\}(?:1|\{\}|\{code\}|\{error:#\})|main -> host: \$test_latency\(7\) = \{reply:\?\}|host -> main: \{\} requests so far)$/, 'extension host status channel');
		case 'extension_host_start.rs#ACTIVATED_PREFIX':
		case 'extension_host_start.rs#HANDSHAKE_PREFIX':
		case 'extension_host_start.rs#EXITED_LINE':
		case 'extension_host_start.rs#FAILED_PREFIX':
		case 'extension_host_start.rs#TESTS_EXIT_PREFIX':
			return matches(/^(?:eager extensions activated: |handshake done, pid |extension host exited|extension host failed: |extension tests exit )$/, 'extension host status parser token');
		case 'extension_point_messages.rs#notebooks':
			return matches(/^Notebook (?:does not specify type-property|type '\{view_type\}' already used|renderer does not specify (?:entry point|id-property)|preload does not specify (?:entry point|type-property))$/, 'literal collector diagnostic in notebookServiceImpl.ts');
		case 'extension_point_messages.rs#semantic_token_types_and_modifiers':
		case 'extension_point_messages.rs#colors':
		case 'extension_point_messages.rs#icons':
			if (english === 'configuration.colors.defaults.{name}') return 'manifest property path';
			return matches(/^\^\[A-Za-z0-9.*\$$/, 'manifest identifier validation pattern');
		case 'extension_recommendations.rs#workspace_recommendations':
			if (english.startsWith('^([a-z0-9A-Z]') && english.endsWith('*)$')) return 'publisher and extension ID validation pattern';
			if (english === '{id} (bad format) Expected: <provider>.<name>\n' || english === 'The {} extension(s) below, in workspace recommendations have issues:\n{message}') return 'literal validation warning in workspaceRecommendations.ts';
			return;
		case 'menus.rs#extension_menus':
			if (['viewContainer == workbench.view.debug', '`viewContainer/title`', '`viewContainer == workbench.view.debug`', '"when"'].includes(english)) return 'manifest syntax quoted by menusExtensionPoint.ts';
			return;
		case 'perf.rs#extension_runtime_error':
			return matches(/^Error$/, 'errors.ts getErrorMessage fallback');
		case 'main_thread_message.rs#show_extension_message':
			return matches(/^_extension_message_handle_\{\}$/, 'extension message action handle');
		case 'walkthroughs.rs#from_extension':
		case 'workbench/welcome_page.rs#track_walkthrough_extensions':
			return matches(/^(?:\{extension_id\}#\{walkthrough_id\}|\{id\}#(?:\{\})?|extensionInstalled:\{\})$/, 'walkthrough ID or completion event');
		case 'workbench/configuration.rs#extension_host_activated':
		case 'workbench/url_handler.rs#handle_extension_url':
		case 'workbench/kernel_picker.rs#show_kernel_extensions':
			if (/^\$(?:handleExternalUri|activateByEvent)$/.test(english)) return 'extension host RPC method';
			if (english === '@tag:notebookKernel{pascal_cased}') return 'notebook kernel search syntax';
			return matches(/^on(?:FileSystem:\{scheme\}|Uri:\{extension\}|Notebook:\{view_type\})$/, 'extension activation event');
		case 'workbench/extension_bisect.rs#start_extension_bisect':
			return matches(/^invalid state$/, 'literal guard error in extensionBisect.ts');
		case 'workbench/extension_editor.rs#extension_editor_header':
			if (english === 'pre-release') return 'literal version badge in extensionEditor.ts';
			if (english === ' ({count})') return 'parenthesized rating count';
			return matches(/^Menlo$/, 'font family');
		case 'workbench/extension_editor.rs#additional_details':
			if (english === 'Menlo') return 'font family';
			return matches(/^resource-\{label\}$/, 'extension resource element ID');
		case 'workbench/extension_editor.rs#extension_features':
		case 'workbench/extension_features.rs#feature_table':
			return matches(/^feature-(?:(?:row|label)-\{index\}|header-\{column\}|cell-\{index\}-\{column\})$/, 'extension feature element ID');
		case 'workbench/extension_editor.rs#webview_theme_styles':
			return matches(/^editor$/, 'theme settings section');
		case 'workbench/extension_editor.rs#render_body':
			return matches(/^<!DOCTYPE html>\s*<html>\s*<head>[\s\S]*?<\/head>\s*<body>\s*\{body\}\s*<\/body>\s*<\/html>$/, 'HTML shell around extension-supplied content');
		case 'workbench/extension_editor.rs#extension_markdown_styles':
			return matches(/^DEFAULT_MARKDOWN_STYLES = `$/, 'stylesheet extraction delimiter');
		case 'workbench/extension_editor.rs#update_extension_editor_webviews':
		case 'workbench/extension_editor.rs#handle_extension_editor_event':
		case 'workbench/extension_editor.rs#webview_origin':
			if (english === "'self' https://*.vscode-cdn.net") return 'webview content security policy';
			return matches(/^extension-editor[-/]\{\}$/, 'extension editor webview ID');
		case 'workbench/extension_features.rs#default_value':
			return matches(/^(?:boolean|integer|number|string|array|object)$/, 'JSON Schema type token');
		case 'workbench/extension_features.rs#custom_editor_priority':
			return matches(/^\{name\}: \{\}$/, 'manifest priority pair per extensionPoint.ts renderPriority');
		case 'workbench/extension_features.rs#commands_table':
		case 'workbench/extension_features.rs#languages_table':
		case 'workbench/extension_features.rs#themes_markdown':
		case 'workbench/extension_features.rs#runtime_status_markdown':
		case 'workbench/extension_features.rs#json_code_block':
			if (['&nbsp;', '### {title}\n\n', '### {}\n\n{state}', '$(error)&nbsp;{error}\n\n', '$({icon})&nbsp;{message}\n\n', '\n```json\n{}\n```\n'].includes(english)) return 'Markdown layout around feature data';
			return;
		case 'workbench/extension_features.rs#format_hex':
			return matches(/^#(?:\{:02x\}){3}$/, 'RGB color serialization');
		case 'workbench/extension_features.rs#feature_cell':
		case 'workbench/extension_features.rs#cell_widths':
		case 'workbench/extension_features.rs#blocks_widths':
		case 'workbench/extension_features.rs#inline_widths':
			return matches(/^Menlo$/, 'font family');
		case 'workbench/extension_management.rs#register_extension_management_commands':
			if (english === 'VSIX Extensions') return 'literal file filter from extensions.contribution.ts';
			if (english === "Extension '{id}' is not installed.") return 'error pattern replaced by localized notInstalled';
			return;
		case 'workbench/extension_management.rs#download_settings':
			return matches(/^CachedExtensionVSIXs$/, 'VSIX cache directory');
		case 'workbench/extension_management.rs#download_resource':
			return matches(/^\{scheme\}:\/\/\{\}\{\}$/, 'gallery download URI');
		case 'workbench/extension_management.rs#vsix_file_name':
			return matches(/^(?:-\{platform\}|\{id\}-\{version\}\{suffix\}\.vsix)$/, 'VSIX cache file name');
		case 'workbench/extension_management.rs#version_pick':
			return matches(/^ \(\{pre_release\}\)$/, 'parentheses around localized version badge');
		case 'workbench/extensions_list_view.rs#extensions_title':
			return matches(/^\{container\}: \{\}$/, 'localized container and pane joined as in viewPaneContainer.ts');
		case 'workbench/extensions_list_view.rs#INSTALL_ACTIONS_GROUP':
		case 'workbench/extensions_list_view.rs#UPDATE_ACTIONS_GROUP':
			return matches(/^0_(?:install|update)$/, 'extension menu group ID');
		case 'workbench/extensions_list_view.rs#extensions_pane_body':
		case 'workbench/extensions_list_view.rs#extension_actions':
		case 'workbench/extensions_list_view.rs#extension_button':
			return matches(/^(?:retry-store-\{store\}|manage-\{id\}|extension-(?:button|action)-\{\}-\{\})$/, 'extension button ID');
		case 'workbench/extensions_list_view.rs#activation_time':
			return matches(/^activation-time \{\} \{time\}$/, 'activation time debug selector');
		case 'workbench/extensions_list_view.rs#extensions_filter_actions':
		case 'workbench/extensions_view.rs#register_extensions_view_commands':
			return matches(/^extensions\.(?:actions\.searchByCategory\.\{category\}|sort\.\{(?:id|sort)\})$/, 'extension search command ID');
		case 'workbench/extensions_view.rs#view_query':
		case 'workbench/extensions_view.rs#visible_views':
		case 'workbench/extensions_view.rs#BUILTIN_FEATURES_QUERY':
		case 'workbench/extensions_view.rs#load_pane':
		case 'workbench/extensions_view.rs#load_gallery':
		case 'workbench/extensions_view.rs#recommendations_for':
		case 'workbench/extensions_view.rs#load_recommendations_pane':
		case 'workbench/extensions_view.rs#gallery_options':
		case 'workbench/localization.rs#display_language_pick_event':
		case 'workbench/localization.rs#set_locale':
		case 'workbench/localization.rs#query_language_packs':
			return matches(/^(?:\{query\} @installed|@mcp|@agentplugins|@builtin(?: category:(?:none|themes|"[a-z ]+"))+|@id:(?:\{(?:extension_id)?\})?|@recommended(?::(?:workspace|all))?|@popular|@recentlyPublished|category:"language packs")$/, 'extension search syntax');
		case 'workbench/extensions_view.rs#extensions_pane_updated':
		case 'workbench/extensions_view.rs#update_extensions_panes':
			return matches(/^\{(?:id)?\}\.size$/, 'extension view size key');
		case 'workbench/extensions_view.rs#auto_update_extensions':
		case 'workbench/extensions_view.rs#toggle_auto_update_for':
		case 'workbench/extensions_view.rs#is_auto_update_enabled_for':
		case 'workbench/extensions_view.rs#auto_updated_while_off':
			return matches(/^-\{id\}$/, 'auto-update exclusion setting');
		case 'workbench/extensions_view.rs#request_extension_icon':
			return matches(/^(?:GET|status \{\})$/, 'icon HTTP request or discarded fetch error');
		case 'workbench/extensions_view.rs#image_format':
			return matches(/^<svg$/, 'SVG format detection');
		case 'workbench/localization.rs#language_entries':
			return matches(/^ \$\(cloud-download\) \{\}$/, 'download codicon and install count');
		case 'workbench/extensions_list_view.rs#install_count_small':
		case 'workbench/localization.rs#install_count_label':
			return matches(/^\{\}[MK]$/, 'compact install count per extensionsWidgets.ts and languagePacks.ts');
		case 'workbench/localization.rs#relaunch':
			if (english === '/bin/sh' || english === '-c' || english === 'while kill -0 "$0" 2>/dev/null; do sleep 0.1; done; cd "$1"; shift; exec "$@"') return 'restart command or shell argument';
			return;
		case 'workbench/status_entries.rs#extension_status_item':
			if (english === 'node_modules/@vscode/codicons/src/icons/loading.svg') return 'status spinner asset path';
			if (/^status-entry-(?:hover-)?\{\}$/.test(english)) return 'extension status element ID';
			return matches(/^(?:Foreground|statusBarItem\.\{kind\}(?:Foreground|Background))$/, 'status bar theme color key');
	}
}
