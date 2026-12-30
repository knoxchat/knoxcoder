// Reviewed literals from the file, dialog and source control inventories. Restrict each
// decision to the Rust declaration and value. Pane titles and translated defaults remain
// available to the scanner even when the surrounding row also contains IDs and paths.
type Rule = [symbols: RegExp, values: RegExp, reason: string];

const rules: Record<string, Rule[]> = {
	'app_icon.rs': [[/^window_icon$/, /^default$/, 'application logo variant']],
	'backups.rs': [
		[/^(workspaces_file|empty_window_backups)$/, /^Backups(?:\/workspaces\.json)?$/, 'workspace backup path'],
		[/^read_workspaces$/, /^folders$/, 'workspace backup JSON property'],
	],
	'main.rs': [
		[/^open_window$/, /^User$/, 'user settings directory'],
		[/^startup_settings$/, /^User\/settings\.json$/, 'default profile settings path'],
	],
	'windows_state.rs': [[/^storage_file$/, /^User\/globalStorage\/storage\.json$/, 'window state storage path']],
	'power/windows.rs': [
		[/^workstation_locked$/, /^default$/, 'Win32 desktop name'],
		[/^thermal_state$/, /^unknown$/, 'power monitor thermal state'],
		[/^observe$/, /^RSCodePowerMonitorHostWindow$/, 'Win32 window class'],
		[/^window_proc$/, /^\$onDid(ChangeOnBatteryPower|Suspend|Resume|LockScreen|UnlockScreen)$/, 'power monitor RPC method'],
	],
	'keyboard_layout/windows.rs': [[/^read_layout_info$/, /^(System\\CurrentControlSet\\Control\\Keyboard Layouts\\\{name\}|Layout (Id|Text))$/, 'Windows keyboard layout registry key']],
	'policy/windows.rs': [[/^(WATCHED_PATH|read_policy)$/, /^(Software\\Policies|\{WATCHED_PATH\}\\Microsoft\\\{\})$/, 'Windows policy registry path']],
	'host_sync.rs': [[/^send_workspace_(data|folder_locations)$/, /^\$acceptWorkspace(Data|FolderLocations)$/, 'workspace RPC method']],
	'editor/find/search.rs': [[/^unicode_escapes_as_hex$/, /^(\\u|\\x\{\{\{hex\}\}\})$/, 'Unicode escape conversion']],
	'editor/find/replace_pattern.rs': [[/^substitute$/, /^(\{\}|\$)\{remainder\}$/, 'replacement pattern substitution']],
	'editor/in_place_replace.rs': [[/^js_number_to_string$/, /^(-?Infinity|\{mantissa\}e\+\{exponent\})$/, 'JavaScript numeric spelling']],
	'explorer.rs': [[/^file_sorter$/, /^default$/, 'Explorer sort order setting value']],
	'explorer/files_filter.rs': [[/^new$/, /^(\.gitignore|\{dir\}\/)$/, 'Git ignore path']],
	'file_actions.rs': [
		[/^(SUFFIX|SUFFIX_FILE|PREFIX_FILE|PREFIX_FILE_NO_NAME|TRAILING_NUMBER|PREFIX_FOLDER)$/, /\\d\+.*\$$/, 'file name increment regular expression'],
		[/^increment_file_name$/, /^(\{copy\}( \{\}|\{\} copy)|\{prefix\} copy\{extension\}|\{next\}(\{\}){1,2}|\{name\}\.?1)$/, 'fileActions.ts incrementFileName naming convention'],
		[/^next_number$/, /^\{digits\}\{too_big\}$/, 'file name numeric suffix'],
	],
	'file_dialog.rs': [[/^filter_specs$/, /^\*\.\{extension\}$/, 'file picker extension glob']],
	'file_dialog/linux.rs': [[/^filters$/, /^\*\.\{extension\}$/, 'file picker extension glob']],
	'file_icons.rs': [
		[/^named$/, /^\{parent\}\/\{key\}$/, 'icon theme lookup path'],
		[/^(move_to|line_to|quad_to|curve_to|close)$/, /^[MLQCZ][ {}xy0-9]*$/, 'SVG path command'],
		[/^paint$/, /^<svg xmlns=.*<\/svg>$/, 'SVG icon markup'],
	],
	'recently_opened.rs': [[/^COMMON_FILES_FILTER$/, /^(COMMIT_EDITMSG|MERGE_MSG)$/, 'Git message file name']],
	'search_editor.rs': [
		[/^SEARCH_EDITOR_EXT$/, /^\.code-search$/, 'search document extension'],
		[/^suggest_file_name$/, /^Search$/, 'searchEditorInput.ts default file stem'],
		[/^serialize_search_result_for_editor$/, /^\{result_count\} - \{file_count\}$/, 'separator between localized search counts'],
		[/^(file_to_search_result_format|match_to_search_result_format)$/, /^(\{label\}:|  (\{padding\})?\{number\}  \{context_text\}|  \{padding\}\{line_number\}: |\{prefix\}\{stripped\})$/, 'search editor line syntax'],
	],
	'search_model.rs': [[/^new$/, /^\\b$/, 'regular expression word boundary']],
	'trusted_domains.rs': [
		[/^(LOCALHOST|LOOPBACK|IPV6_LOOPBACK|ESCAPE|NON_ASCII_ESCAPE|ASCII_ESCAPE)$/, /^(\(\?i\)|\^|%).*(localhost|127|::1|%?\[0-9a-f\])/, 'trusted URL matching pattern'],
		[/^(normalize_url_pattern|encode_url_path_for_matching|test_url_matches_glob|normalize_authority_for_matching|do_url_part_match)$/, /^(\{prefix\}\{pattern\}|%3F|\{\}:\/\/\{glob_url\}|\.invalid|\{glob_part\}\/)$/, 'trusted URL normalization syntax'],
	],
	'update.rs': [
		[/^type_name$/, /^(disabled|checking for updates|available for download)$/, 'update state transition log token'],
		[/^feed_url$/, /^\{update_url\}\/(download\/pre-release\/\{platform\}-prerelease|latest\/download\/\{platform\})\.json$/, 'release feed URL'],
		[/^(fetch_feed|download_and_verify)$/, /^(-sSL|--max-time|-w|\n%\{http_code\}|-fsSL|-D|-o)$/, 'curl argument'],
	],
	'update/install.rs': [
		[/^(verify_download|replace|verify_signature|signing_identity|designated_requirement|bundle_executable)$/, /^(\/usr\/bin\/(ditto|codesign|plutil)|-x|-k|--verify|--deep|--strict|-R|=\{requirement\}|-dv|--verbose=2|-d|-r-|-extract|-o)$/, 'update tool path or argument'],
		[/^(signing_identity|designated_requirement|accepted_identity)$/, /^(Identifier|TeamIdentifier|designated => |identifier "\{(old|new)\}")$/, 'codesign field or requirement syntax'],
		[/^(running_bundle|bundle_executable|shipit_dir)$/, /^(Contents\/(MacOS|Info\.plist)|CFBundleExecutable|HOME|Library\/Caches\/\{id\}\.ShipIt)$/, 'application bundle or cache path'],
		[/^(APPLY_UPDATE|spawn_helper)$/, /^(--apply-update|--relaunch|\/silent|\/log|\/mergetasks=runcode,!desktopicon|RunAsInvoker)$/, 'installer option'],
	],
	'update/unattended_restart.rs': [
		[/^(screen_unlocked|suspended|power_changed|update_state_changed|evaluate|keep_awake_limit_reached)$/, /^(the screen got unlocked|the machine (went to sleep anyway, for example because the lid got closed|runs on battery|is under thermal pressure)|the update is no longer ready|the restart (was vetoed|is blocked|did not happen in time)|in the (background|foreground))$/, 'unattended restart diagnostic log'],
	],
	'workspace_trust.rs': [[/^workspace_uris$/, /^Workspaces$/, 'untitled workspace directory']],
	'workbench/command_line.rs': [[/^move_workspace_data$/, /^(Backups|User\/workspaceStorage)$/, 'workspace data directory']],
	'workbench/dialog_view.rs': [
		[/^dialog_markdown$/, /^Menlo$/, 'font family'],
		[/^append_inline_markdown$/, /^&nbsp;$/, 'HTML character entity'],
		[/^drawn_label$/, /^dialog-button-\{label\}$/, 'dialog button ID'],
	],
	'workbench/explorer_actions.rs': [
		[/^incremental_naming$/, /^disabled$/, 'explorer.incrementalNaming setting value'],
		[/^label_suffix$/, /^\{\} files and folders$/, 'explorerViewer.ts literal drag count suffix'],
	],
	'workbench/explorer_find.rs': [[/^(explorer_find_queries|segment_match_pattern)$/, /^(\*\*\/\{segment\}(\/\*\*)?|\*\{pattern_lowercase\}\*)$/, 'Explorer search glob']],
	'workbench/file_compare.rs': [[/^register_file_compare_commands$/, /^(clipboardCompare\{\}|Untitled-\{n\})$/, 'comparison URI scheme or untitled file name']],
	'workbench/file_decorations.rs': [[/^send_decoration_requests$/, /^\$provideDecorations$/, 'file decorations RPC method']],
	'workbench/new_file.rs': [[/^BUILT_IN$/, /^Built-In$/, 'new file origin sentinel localized by the picker']],
	'workbench/notifications_view.rs': [
		[/^register_notifications_commands$/, /^workspace$/, 'notification storage scope'],
		[/^(register_notifications_commands|prompt_notification|show_notifications_position_menu|show_notifications_menu)$/, /^(workbench\.(action\.setNotificationsPosition\.\{id\}|notification\.choice\.\{index\})|_notifications\.menuItem\.\{(slot)?\})$/, 'notification command ID'],
		[/^notification_item_toolbar$/, /^close$/, 'notification action icon'],
	],
	'workbench/opener.rs': [
		[/^DEFAULT_OPENER_ID$/, /^default$/, 'registered opener ID'],
		[/^open_default_external$/, /^(open|-a)$/, 'macOS open command or flag'],
		[/^(watch_window_focus|can_open|open_with)$/, /^\$(onDidChangeWindowFocus|canOpenUri|openUri)$/, 'window or opener RPC method'],
		[/^configure_trusted_domains$/, /^(\*\.\{domain_end\}|\{base\}:\*)$/, 'trusted domain glob'],
	],
	'workbench/quick_access/workspace_symbols.rs': [[/^(search_workspace_symbols|open_workspace_symbol)$/, /^\$(provide|release|resolve)WorkspaceSymbols?$/, 'workspace symbol RPC method']],
	'workbench/quick_open.rs': [[/^file_pick_entry$/, /^close$/, 'quick pick action icon']],
	'workbench/release_notes.rs': [[/^update_release_notes_checkbox$/, /^message$/, 'webview message channel']],
	'workbench/update.rs': [[/^sync_update_settings$/, /^default$/, 'update mode setting value']],
	'workbench/update_title_bar.rs': [
		[/^update_tooltip$/, /^default$/, 'update mode setting value'],
		[/^version_label$/, /^\{version\} \(\{commit\}\)$/, 'clipboard version and complete commit ID'],
	],
	'workbench/welcome_page.rs': [[/^update_welcome_media$/, /^editor$/, 'editor configuration section']],
	'diagnostics.rs': [
		[/^format_workspace_metadata$/, /^(\|  Window \(\{\}\)|\|    Folder .*|(more than )?\{\} files)$/, 'CLI workspace diagnostics report'],
		[/^format_workspace_stats$/, /^(\|      (File types|Conf files|Launch Configs):| \{name\}(\(\{count\}\))?)$/, 'CLI workspace statistics columns'],
	],
	'workbench/auxiliary_windows.rs': [[/^editor_window_title_actions$/, /^pinned$/, 'always-on-top action icon']],
	'workbench/scm_actions.rs': [
		[/^restore_scm_input$/, /^\$onInputBoxValueChange$/, 'SCM input RPC method'],
		[/^open_scm_root_in_external_terminal$/, /^(\/usr\/bin\/open|-a)$/, 'macOS open command or flag'],
		[/^(scm_view_context|view_scm_history_item_changes)$/, /^(scmRepositoryVisible:)?scm\{\}$/, 'SCM repository context ID'],
	],
	'workbench/scm_graph_view.rs': [
		[/^(update_scm_graph|load_scm_graph_page|toggle_scm_history_item)$/, /^\$(provideHistoryItem(Refs|s|Changes)|resolveHistoryItemRefsCommonAncestor)$/, 'SCM graph RPC method'],
		[/^scm_graph_outdated_badge$/, /^Outdated$/, 'scmHistoryViewPane.ts literal badge'],
		[/^(scm_history_item_row|scm_history_change_row)$/, /^scm-history-(item-hover|change)-[-{}\w]+$/, 'graph row or hover ID'],
		[/^(scm_graph_load_more_row|outdated_hover)$/, /^\$\((loading~spin|fold-down|refresh)\)$/, 'graph codicon'],
		[/^change_title$/, /^\{\} \(\{parent_display_id\}\) ↔ \{\} \(\{display_id\}\)$/, 'file names and revision identifiers'],
	],
	'workbench/scm_graph_view/ref_picker.rs': [[/^show_graph_ref_picker$/, /^\$provideHistoryItemRefs$/, 'SCM graph RPC method']],
	'workbench/scm_repositories_view.rs': [
		[/^(id|repository_id|group_id|folder_id)$/, /^(artifact|repo|artifactGroup|artifactFolder):[{}a-z/]+$/, 'repository tree node ID'],
		[/^sync_scm_repository_menus$/, /^(\{prefix\}scm\{handle\}|(scmRepositoryVisibleCount != 1 \|\| )?scmRepositoryVisible:scm\{handle\} == (true|false))$/, 'repository menu context expression'],
		[/^push_artifact_nodes$/, /^(\{parent\}\{\}|\{path\}\/(\{\})?)$/, 'repository artifact path'],
		[/^load_scm_artifacts$/, /^\$provideArtifact(Groups|s)$/, 'SCM artifact RPC method'],
		[/^(scm_repositories_row|scm_artifact_row)$/, /^scm-repositories-[-{}\w]+$/, 'repository row ID'],
		[/^register_scm_repositories_commands$/, /^workbench\.scm\.action\.repositories\.set(SortKey|SelectionMode)\.\{(key|mode)\}$/, 'repository command ID'],
	],
	'workbench/scm_tree.rs': [
		[/^push_children$/, /^\{label\}\/\{next_name\}$/, 'compressed folder path'],
		[/^scm_folder_row$/, /^(scm-folder-\{\}-\{\}-\{\}|\{id\}-hover)$/, 'folder row or hover ID'],
	],
	'workbench/scm_view.rs': [
		[/^(handle_scm_request|focus_scm_repository|edit_scm_input|scm_resource_row)$/, /^\$(setInput|showValidation|setSelectedSourceControl|onInputBoxValueChange|executeResourceCommand)$/, 'SCM RPC method'],
		[/^scm_input_placeholder$/, /^\{0\}$/, 'placeholder token in provider-supplied commit hint'],
		[/^refresh_scm_status_entries$/, /^(\{root\} \(\{\}\)|\{label\} - \{tooltip\})$/, 'provider-supplied SCM labels and tooltip'],
		[/^refresh_scm_status_entries$/, /^status\.scm\.\{index\}$/, 'SCM status ID'],
		[/^scm_input_row$/, /^inputValidation\.\{key\}(Background|Foreground)$/, 'validation theme color ID'],
		[/^scm_(repository_row|repository_parts|input_row|action_button|group_row|resource_row)$/, /^(scm-[-\w{}:?]+|\{id\}-hover)$/, 'SCM row or hover ID'],
		[/^(submenu_button|command_button_with_icon|split_button)$/, /^((submenu|command|split)-button-[-\w{}:?]+|\{submenu:\?\}(-\{\}|_lastActionId))$/, 'menu button or persisted action ID'],
	],
	'workbench/search_actions.rs': [
		[/^(REPLACE_PREVIEW_QUERY|replace_preview_path)$/, /^(\{"scheme":"file"\}|\{\}\?\{REPLACE_PREVIEW_QUERY\})$/, 'replace preview URI query'],
		[/^search_message_link$/, /^@id:files\.exclude,search\.[\w.,]+$/, 'search settings query'],
		[/^(extract_search_file_pattern|merge_search_pattern_if_not_exists)$/, /^(\*\.\{extension\}|\{current\}, \{pattern\})$/, 'search include or exclude glob'],
	],
	'workbench/search_view.rs': [
		[/^search_(folder|file|match)_row$/, /^close$/, 'dismiss result icon'],
		[/^(search_toggle|search_message|search_label_row)$/, /^search-(toggle|message-link|row)-\{\w+\}$/, 'search control ID'],
		[/^show_history_keybinding_hint$/, /^(Up|Down)$/, 'history navigation key name'],
	],
	'workbench/simple_file_dialog.rs': [[/^(filter_file|remote_uri_from|dirname|add_trailing_separator|join_path)$/, /^(\.\{extension\}|\/\{path\}|\{(trimmed|path)\}\/|\{base\}\/\{fragment\})$/, 'file name or path composition']],
	'workbench/text_files.rs': [[/^(open_untitled|untitled_language)$/, /^(Untitled-\{n\}|\$\{activeEditorLanguage\})$/, 'untitled file name or language variable']],
	'workbench/timeline_view.rs': [
		[/^timeline_menus$/, /^(timelineItem == 'localHistory:item'( && !listMultiSelection)?|\{single\} && (localHistoryItemSelectedForCompare|resourceScheme == 'file')|1_compare|2_compare_with|3_contents|4_reveal|5_edit|open|workbench\.action\.localHistory\.\{id\}|\\b\{\}\\b)$/, 'local history command ID, group or visibility expression'],
		[/^(handle_timeline_request|register_exclude_source_command|timeline_menus)$/, /^timeline\.toggleExcludeSource:\{(id|source)?\}$/, 'timeline filter command ID'],
		[/^send_timeline_request$/, /^\$getTimeline$/, 'timeline RPC method'],
		[/^timeline_toolbar$/, /^pinned$/, 'pin toolbar icon'],
		[/^timeline_pane$/, /^\{label\} \(pinned\)$/, 'timelinePane.ts literal pinned suffix'],
		[/^(timeline_focused_hover|show_timeline_toolbar_hover|timeline_icon_button|timeline_inline_actions|timeline_item_row)$/, /^(command-button-hover|timeline-(action(-hover)?|item|hover))-\{\w*\}$/, 'timeline action or hover ID'],
	],
	'workbench/trusted_publishers.rs': [
		[/^(publisher_link|extension_link|publisher_paragraphs)$/, /^\[\{(domain|label)?\}\]\(\{link\}\)$/, 'publisher Markdown link'],
		[/^(gallery_href|urlencoding)$/, /^%\{(byte)?:02X\}$/, 'percent-encoded URL byte'],
	],
	'workbench/workspace_actions.rs': [
		[/^register_workspace_commands$/, /^Workspaces$/, 'untitled workspace directory'],
		[/^recent_pick$/, /^close$/, 'remove recent workspace icon'],
	],
	'workbench/workspace_editing.rs': [
		[/^(create_untitled_workspace|is_own_untitled_workspace|do_enter_workspace|delete_untitled_workspace|move_backups)$/, /^(Workspaces|User\/workspaceStorage|Backups)$/, 'workspace storage directory'],
		[/^copy_workspace_settings$/, /^settings$/, 'workspace JSON property'],
		[/^save_workspace$/, /^\{\n\t"folders": \[\]\n\}$/, 'empty workspace JSON'],
	],
	'workbench/workspace_trust_editor.rs': [
		[/^(trust_features|trusted_folder_row)$/, /^close$/, 'workspace trust action icon'],
		[/^(trust_list|trust_linked_text|trusted_folder_row|trust_action_button)$/, /^(\{id\}-(link-)?\{index\}|(trusted-folder|trust-(pick|edit|delete))-\{index\}|\{id\}-hover)$/, 'workspace trust control ID'],
	],
	'workbench/workspace_trust_view.rs': [
		[/^trust_target$/, /^workspace$/, 'trust target discriminant'],
		[/^register_workspace_trust_commands$/, /^@tag:workspaceTrust$/, 'workspace trust settings query'],
		[/^workspace_trust_changed$/, /^\$onDidGrantWorkspaceTrust$/, 'workspace trust RPC method'],
	],
	'workbench/workspace_watcher.rs': [[/^on_watch_limit$/, /^workspace$/, 'watch limit notification storage scope']],
};

export function filesInvariant(file: string, symbol: string, english: string): string | undefined {
	const root = 'native/crates/app/src/';
	if (!file.startsWith(root) || !file.endsWith('.rs')) return;
	return rules[file.slice(root.length)]?.find(([symbols, values]) => symbols.test(symbol) && values.test(english))?.[2];
}
