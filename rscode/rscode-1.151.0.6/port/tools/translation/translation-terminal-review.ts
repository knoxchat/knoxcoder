// Reviewed parser and wire values for #775 and #776. Require the exact owning source and
// declaration as well as a matching literal. Similar UI text in another call stays in review.
type Rule = [symbols: RegExp, values: RegExp, reason: string];

const rules: Record<string, Rule[]> = {
	'terminal.rs': [
		[/^prompt_sequence$/, /^(A|B|C|D|ContinuationPrompt)$/, 'OSC 633 shell integration marker'],
		[/^input$/, /^input$/, 'recorded terminal event type'],
		[/^(create_environment|sanitized_away)$/, /^(?:[A-Z][A-Z_]+|\.(?:UTF-8|utf8|euc))$/, 'shell environment variable or encoding'],
		[/^(answer_clipboard_loads|clear|format_message_for_terminal|format_loud_message_for_terminal|task_initial_text)$/, /^\s*\x1b/, 'terminal control sequence'],
	],
	'terminal/keys.rs': [[/^evaluate(_character)?$/, /^\{ESC\}/, 'bytes sent by terminal key handling']],
	'terminal/mouse.rs': [[/^report$/, /^\x1b\[/, 'terminal mouse report']],
	'terminal/serialize.rs': [[/^(next_cell|row_end|finish)$/, /^\x1b\[/, 'terminal screen replay escape sequence']],
	'terminal/serialize_html.rs': [
		[/^serialize_html$/, /^<.*>$/, 'HTML clipboard fragment markup'],
		[/^style$/, /^(?:(?:color|background-color|font-weight|text-decoration(?:-color)?|visibility|font-style|opacity): .*;|underline (?:double|wavy|dotted|dashed))$/, 'HTML clipboard CSS'],
		[/^escape$/, /^&(lt|gt|amp|quot);$/, 'HTML character entity'],
	],
	'terminal/osc99.rs': [[/^(handle|button|closed|query_response)$/, /^[ipacouw]=[\w?,{}]+$/, 'OSC 99 notification protocol field']],
	'terminal/injection.rs': [
		[/^(injection|are_login_args|are_pwsh_login_args|are_pwsh_implied_args)$/, /^-{1,2}[a-z-]+$/, 'shell integration launch flag'],
		[/^injection$/, /^(VSCODE_[A-Z_]+|(?:USER_)?ZDOTDIR|\.z(?:shrc|profile|shenv|login))$/, 'shell environment name or zsh startup file'],
		[/^injection$/, /\{scripts\}[/\\]shellIntegration(?:\.ps1|-bash\.sh|\.fish)/, 'shell integration startup command'],
	],
	'terminal/history.rs': [
		[/^fetch_(bash|zsh|python|pwsh|fish)_history$/, /^(?:(?:~\/)?\.(?:bash|zsh|python)_history|XDG_DATA_HOME|\$XDG_DATA_HOME\/fish\/fish_history|(?:~\/)?\.local\/share\/(?:fish\/fish_history|powershell\/PSReadline\/ConsoleHost_history\.txt))$/, 'shell history path or variable'],
		[/^parse_(bash|pwsh)_history$/, /^\{previous\}\n\{line\}$/, 'multiline shell history entry'],
	],
	'terminal/environment_collection.rs': [
		[/^apply$/, /^(APPEND|PREPEND|REPLACE|VSCODE_ENV_\{label\})$/, 'environment collection operation'],
		[/^is_python_activation_variable$/, /^(VSCODE_PYTHON_|PWSH|ZSH|BASH|FISH)$/, 'activation variable component'],
	],
	'workbench/terminal_contrib.rs': [[/^SIGNALS$/, /^SIG(INT|TERM|KILL|STOP|CONT|HUP|QUIT|USR[12])$/, 'POSIX signal name']],
	'workbench/terminal_view.rs': [
		[/^(terminal_profiles|contributed_terminal_profiles|terminal_input_event|show_terminal_profile_name)$/, /^profiles$/, 'terminal profile setting or contribution key'],
		[/^run_selected_text_in_terminal$/, /^\x1b\[200~\{text\}\x1b\[201~$/, 'bracketed paste protocol'],
	],
	'workbench/terminal_host.rs': [
		[/^(start_terminal_host|connect_terminal_to_host|terminal_opened|start_extension_terminal|terminal_closed|terminal_output_to_host|sync_terminals_to_host)$/, /^\$[a-z]\w+$/, 'terminal extension host RPC method'],
		[/^terminal_output_to_host$/, /^onTerminalShellIntegration:(\*|\{shell_type\})$/, 'shell integration activation event'],
	],
	'output.rs': [[/^(OUTPUT_LANGUAGE|LOG_LANGUAGE)$/, /^(Log|log)$/, 'output model language identifier']],
	// taskTemplates.ts ships the JSONC fragments verbatim. abstractTaskService.ts separately
	// localizes tasksJsonComment, and the task picker localizes each template description.
	'tasks/templates.rs': [[/^(DOTNET_BUILD|MSBUILD|COMMAND|MAVEN)$/, /^\t+(?:"|\/\/).*\n$/, 'taskTemplates.ts JSONC content']],
	'tasks/problem_matcher.rs': [
		[/^(fill_defaults|parse_pattern)$/, /^message$/, 'problem matcher capture group field'],
		[/^fill_defaults$/, /^\^.*\$$/, 'built-in compiler output regular expression'],
		[/^parse_file_location$/, /^\$\{workspaceFolder\}$/, 'task variable reference'],
	],
	'tasks/definitions.rs': [
		[/^create_task_identifier$/, /^(boolean|string)$/, 'task definition schema type'],
		[/^sorted_stringify$/, /^null$/, 'serialized task identity'],
	],
	'workbench/task_service.rs': [[/^(provide_tasks|run_task|start_task|launch_task|task_process_exited|task_ended)$/, /^\$(provideTasks|onWillStartTask|OnDidEndTask|onDidStartTask(?:Process|ProblemMatchers)?|onDidEndTask(?:Process|ProblemMatchers))$/, 'task extension host RPC method']],
	'debug.rs': [
		[/^(new|to_json)$/, /^(enabled|condition)$/, 'breakpoint serialization field'],
		[/^dtos$/, /^function$/, 'breakpoint DTO type'],
	],
	'debug/configuration.rs': [[/^collect_variables$/, /^input$/, 'launch configuration variable prefix']],
	'debug/session.rs': [[/^from_adapter_paths$/, /^event$/, 'debug adapter message type']],
	'workbench/breakpoint_widget.rs': [[/^accept_breakpoint_widget$/, /^condition$/, 'breakpoint update field']],
	'workbench/debug_service.rs': [
		[/^register_host_breakpoints$/, /^(condition|function)$/, 'breakpoint DTO field or type'],
		[/^accept_adapter_message$/, /^event$/, 'debug adapter message type'],
	],
	'workbench/debug_console.rs': [
		[/^register_debug_console_panel_view$/, /^find$/, 'debug console action icon'],
		[/^repl_element$/, /^blank$/, 'debug console tree icon'],
	],
	'workbench/debug_inline_values.rs': [[/^provider_values$/, /^variable$/, 'inline value provider result type']],
	'workbench/problems_view.rs': [[/^marker_json$/, /^message$/, 'marker DTO field']],
	'workbench/testing_message_colorizer.rs': [[/^COLORS$/, /^(Black|Red|Green|Yellow|Blue|Magenta|Cyan|White)$/, 'terminal.ansi and terminal.ansiBright theme color suffix']],
	'workbench/testing_item_menu.rs': [
		[/^result_state_context$/, /^failed$/, 'test result context value'],
		[/^test_item_menus$/, /^(?:builtin@[12]|testing\.\w+ (?:== (?:false|true)|(?:\|\||&&) !testing\.\w+))$/, 'test menu group or visibility expression'],
	],
	'workbench/testing_filter.rs': [[/^(FAILED|EXECUTED|CURRENT_DOC|OPENED_FILES|HIDDEN)$/, /^@(failed|executed|doc|openedFiles|hidden)$/, 'test filter query token']],
	'workbench/testing_results.rs': [
		[/^kind$/, /^message$/, 'test results tree element type'],
		[/^(MESSAGE_PART|EXPECTED_PART|ACTUAL_PART)$/, /^(TestFailureMessage|ExpectedOutput|ActualOutput)$/, 'test result URI component'],
	],
};

export function terminalInvariant(file: string, symbol: string, english: string): string | undefined {
	const root = 'native/crates/app/src/';
	if (!file.startsWith(root) || !file.endsWith('.rs')) return;
	return rules[file.slice(root.length)]?.find(([symbols, values]) => symbols.test(symbol) && values.test(english))?.[2];
}
