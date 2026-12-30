import { expect, test } from 'bun:test';
import { terminalInvariant } from './translation-terminal-review.ts';

const src = 'native/crates/app/src/';

test('shell integration recognizes wire values only in their owning declaration', () => {
	expect(terminalInvariant(src + 'terminal.rs', 'prompt_sequence', 'A')).toBe('OSC 633 shell integration marker');
	expect(terminalInvariant(src + 'terminal.rs', 'prompt_sequence', 'Open')).toBeUndefined();
	expect(terminalInvariant(src + 'terminal.rs', 'input', 'A')).toBeUndefined();
	expect(terminalInvariant(src + 'other/terminal.rs', 'prompt_sequence', 'A')).toBeUndefined();
	expect(terminalInvariant(src + 'terminal/keys.rs', 'evaluate', '{ESC}[Z')).toBeDefined();
	expect(terminalInvariant(src + 'workbench/terminal_contrib.rs', 'SIGNALS', 'SIGINT')).toBeDefined();
	expect(terminalInvariant(src + 'workbench/terminal_contrib.rs', 'SIGNALS', 'Interrupt process (Ctrl+C)')).toBeUndefined();
});

test('literal task template contents differ from task picker descriptions and new task comments', () => {
	const comment = '\t// for the documentation about the tasks.json format\n';
	expect(terminalInvariant(src + 'tasks/templates.rs', 'MSBUILD', comment)).toBeDefined();
	expect(terminalInvariant(src + 'tasks/templates.rs', 'MSBUILD', 'Executes the build target')).toBeUndefined();
	expect(terminalInvariant(src + 'workbench/task_configure.rs', 'new_tasks_json', comment)).toBeUndefined();
	expect(terminalInvariant(src + 'tasks/problem_matcher.rs', 'parse_pattern', 'message')).toBeDefined();
	expect(terminalInvariant(src + 'tasks/problem_matcher.rs', 'parse_pattern', 'Invalid message')).toBeUndefined();
});

test('debug serialization and test theme identifiers do not suppress UI labels', () => {
	expect(terminalInvariant(src + 'debug.rs', 'to_json', 'condition')).toBeDefined();
	expect(terminalInvariant(src + 'workbench/breakpoint_widget.rs', 'breakpoint_icon', 'condition')).toBeUndefined();
	expect(terminalInvariant(src + 'workbench/testing_message_colorizer.rs', 'COLORS', 'Red')).toBeDefined();
	expect(terminalInvariant(src + 'workbench/testing_message_colorizer.rs', 'colorize_test_message', 'Red')).toBeUndefined();
});
