// Reviewed syntax in workbench and preferences sources. Scope by both declaration and value
// so a new UI message in a mixed function remains visible in the translation inventory.
const app = 'native/crates/app/src/';

// Reviewed declarations that use the $method form for extension-host traffic and
// kebab-case templates for GPUI element, hover, and debug selector identities.
const rpcSites: Record<string, string[]> = {
	'hierarchy_model.rs': ['method'],
	'host_sync.rs': ['send_changes', 'send_tabs', 'send_tab_operation', 'send_model_change', 'send_cell_content_change', 'send_saved', 'send_readonly_states', 'send_dirty_state', 'send_visible_ranges', 'send_options', 'send_selection', 'send_configuration_change', 'send_color_theme', 'send_syntax_highlighting_theme_changed', 'send_language_ids', 'activate_by_event'],
	'power/macos.rs': ['power_sources_changed'],
	'workbench/code_lens.rs': ['release_code_lens_lists', 'schedule_code_lenses', 'resolve_code_lenses_in_viewport', 'execute_code_lens_provider'],
	'workbench/color_detector.rs': ['color_presentations'],
	'workbench/color_picker.rs': ['provider_color_presentations'],
	'workbench/comment_node.rs': ['toggle_comment_reaction'],
	'workbench/commenting_ranges.rs': ['refresh_commenting_ranges', 'create_comment_thread_template', 'delete_comment_thread'],
	'workbench/custom_documents.rs': ['dispose_custom_document_edits', 'run_custom_document_edit', 'save_custom_document', 'save_custom_document_as', 'revert_custom_document', 'backup_custom_document'],
	'workbench/document_highlights.rs': ['occurrences_at_position'],
	'workbench/document_symbols.rs': ['outline_model'],
	'workbench/format.rs': ['DOCUMENT', 'RANGE', 'ON_TYPE', 'format_document_with_provider', 'format_ranges_with_provider', 'format_on_type', 'execute_format_provider', 'execute_format_on_type_provider'],
	'workbench/goto_symbol.rs': ['DEFINITION', 'DECLARATION', 'TYPE_DEFINITION', 'IMPLEMENTATION', 'REFERENCES'],
	'workbench/host_requests.rs': ['try_open_document', 'set_model_encoding', 'try_create_document'],
	'workbench/inlay_hints.rs': ['schedule_inlay_hints', 'release_inlay_hint_lists', 'has_inlay_hints_provider', 'resolve_inlay_hint', 'execute_inlay_hint_provider'],
	'workbench/inline_completions.rs': ['request_inline_completions', 'free_inline_completion_list', 'end_of_lifetime', 'accept_inline_completion_part'],
	'workbench/interactive.rs': ['register_interactive_commands', 'create_interactive_input', 'release_interactives'],
	'workbench/kernel_picker.rs': ['select_picked_kernel'],
	'workbench/language_status.rs': ['SET'],
	'workbench/linked_editing.rs': ['first_linked_ranges'],
	'workbench/links.rs': ['request_links', 'release_links', 'release_link_list', 'open_link_occurrence', 'execute_link_provider'],
	'workbench/logs_actions.rs': ['set_log_level', 'set_default_log_level'],
	'workbench/parameter_hints.rs': ['provide_signature_help'],
	'workbench/paste_edits.rs': ['prepare_document_paste', 'paste_with_providers', 'apply_paste_edit'],
	'workbench/selection_ranges.rs': ['ask_selection_range_providers'],
	'workbench/semantic_tokens.rs': ['DOCUMENT_REGISTER', 'RANGE_REGISTER', 'inspector_semantic_tokens', 'release_semantic_tokens', 'fetch_document_semantic_tokens_now', 'tokenize_viewport_now', 'provide_document_semantic_tokens', 'provide_document_range_semantic_tokens_legend', 'provide_document_range_semantic_tokens'],
	'workbench/tree_view.rs': ['handle_tree_view_request', 'expand_tree_items', 'select_tree_item', 'fetch_tree_children', 'sync_tree_views', 'select_clicked_tree_item', 'resolve_tree_item', 'send_checkbox_states', 'start_tree_drag', 'drop_tree_items', 'toggle_tree_item'],
	'workbench/unattended_restart.rs': ['power_event'],
	'workbench/url_handler.rs': ['register_uri_handler'],
	'workbench/user_activity.rs': ['set_user_active'],
};

const elementSites: Record<string, string[]> = {
	'workbench/accessible_view.rs': ['accessible_view_widget'],
	'workbench/activity.rs': ['container_activity_badge'],
	'workbench/activity_bar_menu.rs': ['bar_insert_line'],
	'workbench/add_tab.rs': ['add_tab_button'],
	'workbench/appearance_customization.rs': ['appearance_choice'],
	'workbench/breadcrumbs/picker.rs': ['breadcrumbs_picker_widget'],
	'workbench/comment_node.rs': ['comment_node', 'collapsible_comment_body', 'comment_title_actions', 'comment_edit_form', 'comment_reactions'],
	'workbench/comment_thread_floating.rs': ['floating_comment_widget', 'floating_sashes'],
	'workbench/comment_thread_widget.rs': ['comment_thread_zone', 'comment_reply_form', 'comment_thread_additional_actions', 'comment_button_with_dropdown'],
	'workbench/comments_view.rs': ['comments_resource_row', 'comment_thread_row'],
	'workbench/coverage_decorations.rs': ['coverage_toolbar_action', 'coverage_inline_boxes'],
	'workbench/inline_completions.rs': ['inline_hint_button', 'inline_status_bar_item'],
	'workbench/menubar.rs': ['custom_menubar'],
	'workbench/outline_actions.rs': ['outline_action_button'],
	'workbench/outline_pane.rs': ['outline_row', 'outline_element_label'],
	'workbench/panel.rs': ['panel_tab'],
	'workbench/quick_input_view.rs': ['quick_input_row', 'quick_input_separator_row'],
	'workbench/side_bar.rs': ['compact_activity_icon'],
	'workbench/status_entries.rs': ['status_bar_entry'],
	'workbench/title_bar_actions.rs': ['title_bar_global_buttons'],
	'workbench/tree_view.rs': ['tree_view_pane', 'tree_view_message', 'tree_row', 'tree_item_checkbox'],
	'workbench/view_panes.rs': ['with_pane_drop', 'pane_header'],
	'workbench/walkthrough_part.rs': ['playground_body'],
	'workbench/welcome_page.rs': ['welcome_index_list', 'welcome_start_list', 'welcome_recent_list', 'walkthrough_tile', 'welcome_details', 'walkthrough_steps', 'step_description', 'linked_text_paragraph'],
};

export function shellInvariant(file: string, symbol: string, english: string): string | undefined {
	if (!file.startsWith(app)) return;
	const matches = (syntax: RegExp, reason: string) => syntax.test(english) ? reason : undefined;
	const path = file.slice(app.length);
	if (/^\$[a-z]\w+$/.test(english) && rpcSites[path]?.includes(symbol)) return 'extension host RPC method';
	if (/^[a-z][a-z-]+-(?:\{\w*\}-)*\{\w*\}$/.test(english) && elementSites[path]?.includes(symbol)) return 'GPUI element or selector identifier';
	switch (path + '#' + symbol) {
		case 'app_icon.rs#DEFAULT_LIGHT':
		case 'app_icon.rs#DEFAULT_DARK':
		case 'app_icon.rs#BARS_LIGHT':
		case 'app_icon.rs#BARS_DARK':
		case 'app_icon.rs#BARS_CREAM_LIGHT':
		case 'app_icon.rs#BARS_CREAM_DARK':
			return matches(/^(OUT_DIR|\/AppIcon(Bars(Cream)?)?-(Default|Dark)\.png)$/, 'generated icon asset path');
		case 'workbench/markdown_view.rs#markdown_inline':
			return matches(/^\{id\}-\{start\}$/, 'Markdown run identifier');
		case 'workbench/welcome_page.rs#welcome_page_frame':
			return matches(/^(onSettingChanged:\{\}|onContext:\{expression\}|onView:\{view\})$/, 'walkthrough completion event');
		case 'workbench/keyboard.rs#dispatch_key':
		case 'workbench/keyboard.rs#single_modifier_dispatch':
		case 'workbench/keyboard.rs#finish_dispatch':
			// abstractKeybindingService.ts logs raw troubleshooting traces. Its status messages are localized.
			return matches(/^(\/ Received  keydown event - |\| Converted keydown event - |\+ (Ignoring keybinding dispatch |(Continuing|Entering) multi-chord mode|Invoking command |Leaving \{mode\}: |Storing single modifier |Clearing single modifier )|\\ Keyboard event cannot be dispatched |\/ Dispatching single modifier chord )/, 'keybinding dispatch trace');
		case 'workbench/goto_symbol.rs#DEFINITION':
		case 'workbench/goto_symbol.rs#DECLARATION':
		case 'workbench/goto_symbol.rs#TYPE_DEFINITION':
		case 'workbench/goto_symbol.rs#IMPLEMENTATION':
		case 'workbench/goto_symbol.rs#REFERENCES':
		case 'workbench/goto_symbol.rs#register_goto_symbol_commands':
			return matches(/^(Definition|Declaration|TypeDefinition|Implementation|Reference|_execute\{id\}Provider(_recursive)?)$/, 'symbol provider command or setting suffix');
		case 'workbench/custom_documents.rs#working_copy_uri':
			return matches(/^\$mid$/, 'serialized URI marker');
		case 'host_sync.rs#send_changes':
			return matches(/^onLanguage:\{\}$/, 'extension activation event');
		case 'workbench/quick_access/views.rs#view_pick_items':
		case 'workbench/view_containers.rs#register_view_focus_commands':
			return matches(/^\{(id|view|DEBUG_WELCOME_VIEW)?\}\.focus$/, 'view focus command identifier');
		case 'workbench/view_visibility.rs#container_storage_id':
			return matches(/^(Comments|(\{(generated)?\}|workbench\.view\.extension\.\{other\})\.state)$/, 'persisted container state key');
		case 'workbench/title_bar_actions.rs#register_title_bar_actions':
		case 'workbench/activity_bar_menu.rs#show_composite_context_menu':
			return matches(/^((configureKeybinding\/|@command:)\{(open_command|QUICK_OPEN_WITH_MODES)\}|toggle\.\{setting\}|\{MOVE_CONTAINER_PREFIX\}\{\})$/, 'command identifier or keybinding query');
		case 'contextkey.rs#serialize':
			return matches(/^(!\{key\}|\{key\} ([<>]=? \{\}|[!=]= '\{\}'|(not )?in '\{value_key\}'|=~ \/\{\}\/\{\})|!\(\{key\} =~ \/\{\}\/\{\}\))$/, 'serialized context key expression');
		case 'contextkey.rs#regex_value':
			return matches(/^REGEX$/, 'context key parser token');
		case 'contextkey.rs#number_string':
		case 'contextkey.rs#js_string':
			return matches(/^(NaN|-?Infinity|null)$/, 'JavaScript scalar literal');
		case 'keyboard_mapper.rs#is_duplicate_modifier_case':
			return matches(/^(Control|Shift|Alt|Meta)Right$/, 'modifier scan code');
		case 'keyboard_mapper.rs#combo_string':
			return matches(/^((Ctrl|Shift|Alt)\+|\{\}\{\}\{\}\{name\})$/, 'keyboard mapping dump syntax');
		case 'diagnostics.rs#machine':
			return matches(/^(\/usr\/sbin\/sysctl|-n|Darwin|Windows_NT|\/proc\/(cpuinfo|meminfo|sys\/kernel\/osrelease)|\/sys\/devices\/system\/cpu\/cpu0\/cpufreq\/scaling_cur_freq|model name|MemTotal|MemAvailable|SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion|HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0|Current(MajorVersionNumber|MinorVersionNumber|BuildNumber)|ProcessorNameString|~MHz)$/, 'system information path, field or command');
		case 'diagnostics.rs#VM_OUIS':
			return matches(/^([A-F0-9]{2}:){2}[A-F0-9]{2}$/, 'network adapter vendor prefix');
		case 'ps.rs#list_processes':
			return matches(/^(\/bin\/ps|-ax|-o|pid=,ppid=,pcpu=,pmem=,command=|LC_NUMERIC|screen size is bogus)$/, 'process listing command or output pattern');
		case 'ps.rs#node_agent_cli':
			return matches(/^\\(claude-code|codex|command-code|copilot|gemini-cli)\\$/, 'process path segment');
		case 'shell_env.rs#shell_command':
			return matches(/^(-(Login|Command|i|l|c|ic)|((\^\/bin\/sh -c ')?printf |\[Console\]::Out\.Write\(|import os, sys; sys\.stdout\.write\().*\{mark\}.*)$/, 'environment capture command or argument');
		case 'nls.rs#os_locale':
			return matches(/^(LC_ALL|LC_MESSAGES|LANG|C)$/, 'POSIX locale name or environment variable');
		case 'encoding_guess.rs#start_worker':
		case 'workbench/language_detection.rs#start_worker':
			return matches(/^(--eval|VSCODE_NODE_MODULES|DO_NOT_TRACK|VSCODE_LANGUAGE_DETECTION_ROOT|node_modules\/@vscode\/vscode-languagedetection|\.\.\/language_detection\/worker\.mjs)$/, 'worker environment, path or launch option');
		case 'workbench/proxy_auth.rs#read_mac_ca_certificates':
			return matches(/^(\/usr\/bin\/security|-a|-p)$/, 'certificate command or argument');
		case 'keyboard_layout/macos.rs#<module>':
		case 'power/macos.rs#<module>':
		case 'policy/macos.rs#<module>':
		case 'touch_bar.rs#<module>':
			return matches(/^(C(-unwind)?|Carbon|CoreFoundation|CoreGraphics|CoreServices|IOKit)$/, 'native ABI or framework name');
		case 'power/linux.rs#screen_saver':
		case 'power/linux.rs#logind':
		case 'power/linux.rs#system_idle_time':
		case 'power/linux.rs#screen_locked':
		case 'power/linux.rs#on_battery_power':
		case 'power/linux.rs#create_assertion':
		case 'power/linux.rs#release_assertion':
		case 'power/linux.rs#watch_accessibility_display':
		case 'metered_connection.rs#watch':
		case 'workbench/accessibility.rs#watch_assistive_apps':
			return matches(/^(\/org\/[\w/]+|GetIdletime|GetSessionIdleTime|LockedHint|OnBattery|Inhibit|UnInhibit|ReadOne|SettingChanged|Metered|ScreenReaderEnabled)$/, 'D-Bus path, method, property or signal');
		case 'workbench/image_carousel.rs#carousel_page':
			return matches(/^(\\u003c|\{\{(csp_source|nonce|images|icons|start_index)\}\}|'self' https:\/\/\*\.vscode-cdn\.net)$/, 'carousel HTML template or content security policy');
		case 'workbench/markdown_document.rs#escape':
		case 'workbench/markdown_document.rs#escape_without_encoding':
			return matches(/^&(amp|quot|lt|gt);$/, 'HTML character reference');
		case 'workbench/markdown_document.rs#sanitize_link':
		case 'workbench/markdown_document.rs#render_markdown_document':
			return matches(/^( (href|title|src)="\{\}"| class="language-\{\}"|<a\{href\}\{title\}>|<\/a>|<img\{src\} alt="\{\}"\{title\}>|<pre><code\{class\}>\{html\}\n<\/code><\/pre>|<h\{level\} id="\{\}">|<\/h\{level\}>\n)$/, 'Markdown renderer HTML template');
		case 'semantic_tokens.rs#new':
			return matches(/^(string|number|operator|namespace|struct|class|interface|function|method|variable|property|event)$/, 'TokenClassificationRegistry token type');
		case 'syntax/tree_sitter.rs#standard_token_type':
		case 'theme.rs#GROUPS':
			return matches(/^(string|variable)$/, 'TextMate token scope');
		case 'codicons.rs#DERIVED':
			return matches(/^close$/, 'base icon name for a derived codicon');
		case 'filters/korean_tables.rs#MODERN_CONSONANTS':
		case 'filters/korean_tables.rs#MODERN_FINAL_CONSONANTS':
		case 'filters/korean_tables.rs#COMPATIBILITY_JAMO':
			return matches(/^[A-Z]$/, 'Hangul keyboard mapping');
		case 'settings_editor/validation.rs#validate':
		case 'settings_editor/validation.rs#numeric_errors':
		case 'settings_editor/validation.rs#validate_array':
		case 'policy.rs#definition_type':
			return matches(/^(string|number|integer|array|object|boolean|null)$/, 'JSON Schema type token');
		case 'settings_editor/validation.rs#js_string_to_number':
			return matches(/^0[xob]$/i, 'JavaScript numeric prefix');
		case 'settings_editor.rs#search_suggestions':
			return matches(/^(@lang:|@ext:|\{prefix\}\{id\} |\{tag\} )$/, 'Settings filter syntax');
		case 'settings_editor.rs#KNOWN_TERM_MAPPINGS':
			return matches(/^(power shell|PowerShell|JavaScript|TypeScript|OCaml|jet brains|re sharper|ReSharper)$/, 'product spelling for generated setting labels');
		case 'settings_import.rs#sources':
			return matches(/^(Library\/Application Support|\.config|APPDATA|AppData|Roaming)$/, 'application data location');
		case 'settings_import.rs#sources_in':
			return matches(/^(User|Code(?: - Insiders)?|Cursor|VSCodium|\.(vscode(?:-oss|-insiders)?|cursor)(-shared)?)$/, 'import source product or directory name');
		case 'main.rs#configure_unc_access':
		case 'user_data_profile.rs#load':
			return matches(/^User$/, 'user data subdirectory');
		case 'profile_template.rs#export_template':
		case 'profile_template.rs#parse_template':
		case 'profile_template.rs#apply_template':
		case 'theme.rs#convert_settings':
			return matches(/^settings$/, 'serialized settings property');
		case 'theme.rs#set_customizations':
			return matches(/^default$/, 'theme color reset sentinel');
		case 'keybinding_editing.rs#update':
		case 'keybinding_editing.rs#entry':
		case 'keybindings.rs#contributed_keybinding_reject':
			return matches(/^key$/, 'keybinding JSON property');
		case 'keybindings.rs#from_keystroke':
		case 'keybindings.rs#single_modifier_dispatch':
		case 'keybindings.rs#user_settings_modifier_labels':
		case 'keybindings.rs#parse_chord':
		case 'keyboard_mapper.rs#single_modifier_dispatch':
		case 'keyboard_mapper.rs#dispatch':
		case 'keybindings_editor.rs#is_modifier_word':
			return matches(/^(meta|option|Meta|(Meta|Alt|Control|Shift)Right|(ctrl|meta|shift|alt)\+)$/, 'keybinding syntax or dispatch code');
		case 'system_wide_keybindings/linux.rs#xdg_trigger':
			return matches(/^(Prior|Next|XF86AudioStop|XF86AudioPlay|Down|CTRL|ALT|SHIFT|LOGO)$/, 'XDG global shortcut trigger');
		case 'host_sync.rs#tab_dto':
			return matches(/^(default|\{group\}~[\w{}~.-]+ )$/, 'extension host tab or editor identifier');
		case 'main_thread_github.rs#fetch_gist':
			return matches(/^(Accept|application\/vnd\.github\+json|X-GitHub-Api-Version|%\{byte:02X\})$/, 'GitHub request header or URL encoding');
		case 'workbench/readonly.rs#message':
			return matches(/^command:\{[01]\}$/, 'read-only action placeholder');
		case 'workbench/markdown_document.rs#is_unsafe_html':
			return matches(/^<(meta|base|iframe|frame|object|embed|script|form|link)$/, 'HTML element prefix');
		case 'power/linux.rs#dispatch_power_signal':
		case 'power/macos.rs#observe_power_events':
			return matches(/^(PrepareFor(Sleep|Shutdown)|\$on(Did(Suspend|Resume|LockScreen|UnlockScreen|ChangeThermalState|ChangeSpeedLimit)|WillShutdown))$/, 'system power event or extension host method');
		case 'main.rs#main':
		case 'cli.rs#main':
		case 'cli.rs#spawn_app':
		case 'shell_env.rs#do_resolve_unix_shell_env':
			return matches(/^(ELECTRON_RUN_AS_NODE|ELECTRON_NO_ATTACH_CONSOLE|VSCODE_(CLI|CWD|SRC|RESOLVING_ENVIRONMENT)|XDG_RUNTIME_DIR|--[a-zA-Z][\w-]*|-[nga]|\/usr\/bin\/open|\{key\}=\{value\})$/, 'launch argument or environment variable');
		case 'walkthroughs.rs#completion_events':
			return matches(/^(onCommand:\{\}|onLink:\{href\}|onContext:\{\}|stepSelected:\{\}|extensionInstalled:\{\})$/, 'walkthrough completion event');
		case 'workbench/views_welcome.rs#workbench_contents':
		case 'walkthroughs.rs#BUILT_INS':
			if (/^\[\{(open|recent|add)?\}\]\((command:[\w.:]+|https:\/\/[^\s)]+)\)$/.test(english)) return 'Markdown link around a translated label';
			if (symbol === 'workbench_contents' && (english === 'default' || english === '2_open')) return 'welcome view condition or group';
			break;
		case 'workbench/user_data_profile.rs#profile_menus':
			if (/^(2_configuration|1_manage(_profiles)?|0_profiles|workbench\.profiles\.actions\.profileEntry\.\{\})$/.test(english)) return 'profile menu group or command identifier';
			break;
		case 'menus.rs#build_workbench_menus':
			if (/^(config|toggle)\.\{setting\}$/.test(english)) return 'setting context or toggle identifier';
			if (/^\{side_by_side\} && config\.diffEditor\.useInlineViewWhenSpaceIsLimited == (true|false)$/.test(english)) return 'diff view context key expression';
			break;
		case 'menus.rs#TITLE_BAR_TOGGLES':
		case 'workbench/customize_layout.rs#SECTIONS':
		case 'workbench/outline_actions.rs#outline_menus':
		case 'walkthroughs.rs#START_ENTRIES':
			break;
		default:
			return;
	}
	// A doubled ampersand can also mark a mnemonic. Require a known context key.
	if (!/^[!() ]*(?:config\.|(?:isWeb|isMac|isCompactTitleBar|isWorkspaceTrusted|isAuxiliaryWindow|isDominatedByLongLines|inDiffEditor|resourceScheme|editorIsOpen|editorPartModal|focusedSessionIsAttach|workspacePlatform|workspaceFolderCount|workbenchState|activeEditor|updateState|testing|multiDiffEditorFileListPosition|multiDiffEditorFileListViewMode|multiCursorModifier|notebookCellLineNumbers|diffEditorAutomaticRenderSideBySide|extensionStatus|extensionDisallowInstall|openFolderWorkspaceSupport|panelAlignment|quickInputAlignment|currentProfile|hasProfiles|outlineSortMode|view|scmHistoryItemCount|scm)\b)/.test(english)) return;
	return matches(/^(?=.*(?:!|[=!]=|&&|\|\|))[!() ]*[a-z][\w.{}]*(?: *(?:[=!]=|&&|\|\|) *[!() ]*(?:[\w.{}]+|'[\w.{}-]*')\)*)*$/, 'menu or view context key expression');
}
