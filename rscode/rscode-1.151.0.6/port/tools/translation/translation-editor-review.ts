// Only protocol identifiers in these workbench handlers. A dollar-prefixed label
// or snippet in a different function is still a translation candidate.
const rpcHandlers: Record<string, string> = {
	'code_actions.rs': 'code_action_calls apply_code_action execute_code_action_provider drop_code_action_request release_code_action_set',
	'color_detector.rs': 'find_color_data',
	'content_hover.rs': 'execute_hover_provider fetch_verbose_hover trigger_async_hover',
	'custom_documents.rs': 'retarget_custom_editor',
	'custom_editors.rs': 'detach_custom_text_editors release_custom_documents resolve_custom_editors resolve_custom_text_editor_navigation custom_text_editor_navigation_resolved dispose_custom_text_editor_navigations reveal_custom_text_editor_range move_custom_editors',
	'editor_insets.rs': 'create_editor_inset sync_editor_insets handle_editor_inset_event',
	'editor_status.rs': 'set_model_language set_editor_encoding',
	'editor_view/multi_diff_editor_view.rs': 'open_scm_history_item_multi_diff',
	'editor_view/quick_diff.rs': 'send_editor_diff_information request_original_resources send_diff_information',
	'editor_view/unchanged_regions_view.rs': 'outline_symbols',
	'folding_providers.rs': 'execute_folding_range_provider compute_folding_ranges folding_debounce_key folding_range_providers folding_range_event',
	'hierarchy_peek.rs': 'CALLS TYPES',
	'inline_completions.rs': 'inline_completions_suggest_accepted',
	'notebook_editor.rs': 'post_renderer_message send_notebook_visible_ranges',
	'notebook_status_bar.rs': 'update_cell_status_bar',
	'notebook_variables.rs': 'provide_variables',
	'notebooks.rs': 'handle_notebook_request add_notebook apply_notebook_edits save_notebook replace_notebook_editor revert_notebook send_notebook_changes run_cells_on_kernel cancel_removed_executions handle_kernel_request data_to_notebook notebook_to_data',
	'paste_edits/drop.rs': 'drop_into_editor',
	'rename.rs': 'resolve_rename_location accept_rename_input execute_document_rename_provider',
	'suggest_controller.rs': 'clear_suggest trigger_on_last_character trigger_suggest resolve_additional_edits execute_completion_item_provider',
	'suggest_widget.rs': 'focus_suggestion suggest_context',
	'webview_panels.rs': 'revive_webview_panel handle_webview_event sync_webview_panels',
	'webview_views.rs': 'update_webview_views resolve_webview_view',
};

// File, declaration and literal must all match. Keep the reason on each JSONL row.
type Rule = [symbols: string, value: RegExp, reason: string];
const rules: Record<string, Rule[]> = {
	'workbench/editor_groups.rs': [
		['register_editor_group_actions', /^(?:First|Second|Third|Fourth|Fifth|Sixth|Seventh|Eighth|Left|Right|Above|Below|Up|Down|Single|TwoColumns|ThreeColumns|TwoRows|ThreeRows|TwoByTwoGrid|TwoColumnsBottom|TwoRowsRight|workbench\.action\.\w+\{(?:ordinal|name)\}\w*)$/, 'editor group command ID component'],
	],
	'workbench/accessible_view.rs': [
		['editor_accessibility_help', /^<keybinding:[\w.]+>$/, 'accessible help shortcut substitution token'],
	],
	'workbench/editor_view.rs': [
		['editor_status_entries', /^(CRLF|LF)$/, 'line ending notation'],
		['tab tab_hover_id breadcrumbs_widget text_area editor_lines fold_control', /^(?:tab|breadcrumb|text-area|overview-ruler|indent-guide|bracket-pair-guide|fold-chevron)-[\w{}-]*\{\w+\}(?:-\{\w+\})*$/, 'editor element ID'],
		['bracket_guide_colors', /^editorBracket(?:Highlight|PairGuide)\.\w+\{n\}$/, 'indexed theme color ID'],
	],
	'workbench/editor_view/multi_diff_editor_view.rs': [
		['TITLE_ACTIONS', /^activeEditor == 'multiDiffEditor'(?: && !?multiDiffEditorAllCollapsed)?$/, 'multi-diff action context expression'],
		['multi_diff_file_list multi_diff_header', /^[ADRM]$/, 'source control file status letter'],
	],
	'workbench/editor_view/font_info.rs': [
		['<module> LINUX_MONOSPACE_FAMILIES', /^(?:Consolas|Courier New|DejaVu Sans Mono|Liberation Mono|Noto Sans Mono|Ubuntu Mono|Droid Sans Mono)$/, 'system font family'],
	],
	'workbench/editor_quick_access.rs': [
		['ALL_PREFIX MRU_PREFIX ACTIVE_GROUP_PREFIX', /^edt (?:(?:mru|active) )?$/, 'Quick Access provider prefix'],
	],
	'workbench/snippet_actions.rs': [
		['global_snippets_template language_snippets_template', /^\t\/\//, 'literal JSONC file content from configureSnippets.ts'],
		['configure_snippets snippet_file_path', /^(?:\.vscode|(?:\{(?:id|language|name)\})?\.(?:json|code-snippets))$/, 'snippet file or directory name'],
	],
	'editor/minimap.rs': [
		['PREBAKED_SCALE_1 PREBAKED_SCALE_2', /^[A-F0-9\s]{128,}$/, 'encoded minimap glyph data'],
	],
	'editor/clipboard.rs': [
		['rich_text_to_copy tokenize_line_to_html tokenize_to_string', /^(?:<\/?(?:div|br|span)\b.*>|&(?:lt|gt|amp);|mtk\{\}| mtk[ibus])$/, 'HTML clipboard markup or token class'],
		['inline_style', /^(?:(?:color|font-style|font-weight|text-decoration):.*;| underline| line-through)$/, 'clipboard CSS declaration'],
	],
	'editor/decoration_types.rs': [
		['apply collect', /^(?:Color|Width|Style|\{property\}\{part\}|text-decoration:\{css\})$/, 'decoration CSS property component'],
	],
	'editor/auto_indent.rs': [
		['indentation_rules on_enter_rules', /^(?:indentationRules|onEnterRules\[\{i\}\])\.(?:beforeText|\{key\})$/, 'language configuration property path'],
	],
	'editor/lines_operations.rs': [
		['TITLE_BOUNDARY CASE_BOUNDARY SNAKE_SINGLE_LETTERS KEBAB_SINGLE_LETTERS UNDERSCORE_BOUNDARY SINGLE_LINE_WORD_BOUNDARY VALID_WORD_START PASCAL_WORD_BOUNDARY UPPER_CASE_WORD', /\\(?:p\{|s|t|S)/, 'word boundary regular expression'],
	],
	'webview/linux.rs': [
		['gdk_keyval', /^(?:Return|BackSpace|Tab|Escape|Delete|Insert|Left|Right|Up|Down|Home|End|Page_Up|Page_Down)$/, 'GDK keyval name'],
		['edit_command', /^(?:Cut|Copy|Paste|SelectAll|Undo|Redo)$/, 'WebKit editing command'],
		['serve answer', /^(?:CONNECT |GET|HTTP\/1\.1 \{status\} \{\}\r\nContent-Length: \{\}\r\n|\{key\}: \{value\}\r\n)$/, 'webview proxy HTTP framing'],
	],
	'webview/macos.rs': [
		['<module> allow_https_scheme_handler handles_url_scheme ENCODING', /^(?:C-unwind|CGColor|CodeGpuiWebview(?:Clip|MessageHandler|SchemeHandler))$/, 'Objective-C class, type or ABI'],
		['start respond', /^(?:Range|Content-Length|HTTP\/1\.1)$/, 'webview HTTP header or version'],
	],
	'webview.rs': [
		['reason', /^(?:OK|Partial Content|Unauthorized|Not Found|Method Not Allowed)$/, 'HTTP status reason phrase'],
		['serve resource_response byte_range', /^(?:Content-Type|Access-Control-Allow-Origin|Cache-Control|Content-Range|Accept-Ranges|bytes=|bytes \{start\}-\{end\}\/\{\})$/, 'resource HTTP header or byte range'],
		['mime_type', /^(?:image\/svg\+xml|application\/xhtml\+xml)$/, 'webview MIME type'],
		['theme_data css_color font_ligatures', /^(?:-apple-system, BlinkMacSystemFont, sans-serif|Menlo, Monaco, 'Courier New', monospace|13px|\{font_size\}px|vscode-\{\}|"liga" (?:on|off), "calt" (?:on|off)|#\{r:02x\}\{g:02x\}\{b:02x\}|rgba\(\{r\}, \{g\}, \{b\}, \{alpha\}\))$/, 'webview CSS theme syntax'],
	],
	'workbench/media_preview/codecs.rs': [
		['mp4_audio_object_type_name mpeg4_audio_object_type_name read_ogg_tracks wav_format_name', /^(?:AAC|MP3|AC-3|E-AC-3|DTS|MPEG Audio|Opus|Speex|\x01vorbis|Vorbis|\x7f?FLAC|Microsoft ADPCM|IMA ADPCM|GSM 6\.10|Windows Media Audio)$/, 'audio codec name or file signature'],
		['read_webm_tracks read_mp4_audio_sample_entry', /^(?:A_AAC\/?|mp4a\.(?:40\.\{audio_object_type\}|\{object_type:X\}))$/, 'media codec identifier'],
	],
	'workbench/media_preview.rs': [
		['IMAGE_PREVIEW_FILE_PATTERN VIDEO_PREVIEW_FILE_PATTERN AUDIO_PREVIEW_FILE_PATTERN', /^\*\.\{[a-z0-9,]+\}$/, 'supported media file glob'],
		['escape', /^&(?:amp|lt|gt|quot);$/, 'HTML entity'],
		['page', /^(?:\{\{[a-z_]+\}\}|\\u003c| autoplay muted| loop| class="error"|\?version=\{\})$/, 'media preview template token or attribute'],
	],
	'workbench/notebook_editor.rs': [
		['notebook_webview_options notebook_webview_styles', /^(?:(?:1|\{\w*\})px|calc\(100% - \{\}px\)|calc\(\{font_size\}px \* 1\.2\))$/, 'notebook layout CSS length'],
		['back_layer_html', /^\{\{[A-Z_]+\}\}$/, 'back layer HTML substitution token'],
		['cells_undo_label', /^(?:(?:Insert|Delete|Move) Cells?|Update Cell (?:Metadata|Language))$/, 'literal notebook undo label from cellEdit.ts and notebookTextModel.ts'],
	],
	'workbench/notebook_status_bar.rs': [
		['cell_language_status_items', /^Search Extensions$/, 'literal command metadata from statusBarProviders.ts'],
		['cell_language_status_items builtin_cell_status_items', /^\$\((?:dialog-warning|notebook-state-(?:success|error|pending|executing~spin))\)$/, 'notebook status codicon'],
	],
};

export function editorInvariant(file: string, symbol: string, english: string): string | undefined {
	const root = 'native/crates/app/src/';
	if (!file.startsWith(root)) return;
	const path = file.slice(root.length);
	if (path.startsWith('workbench/') && /^\$[a-z]\w+$/.test(english)
		&& rpcHandlers[path.slice('workbench/'.length)]?.split(' ').includes(symbol)) return 'extension host RPC method';
	return rules[path]?.find(([symbols, value]) => symbols.split(' ').includes(symbol) && value.test(english))?.[2];
}
