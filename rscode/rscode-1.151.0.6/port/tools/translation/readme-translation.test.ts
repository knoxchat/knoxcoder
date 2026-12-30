import { expect, test } from 'bun:test';
import { inventory } from './translation-inventory.ts';
import { coverage, indexMessages, portStrings } from './readme-translation.ts';

const chat = 'vs/workbench/contrib/chat/browser/actions';
const files = 'vs/workbench/contrib/files/browser/actions';
const units = [
	'| workbench/contrib/browserView | workbench contribution | M17 | removed |  | decision |',
	'| workbench/contrib/remote | workbench contribution |  | removed |  | decision |',
	'| workbench/contrib/chat | workbench contribution |  | removed |  | decision |',
	'| workbench/parts/sessions | workbench part |  | n/a |  | decision |',
	'| workbench/contrib/files | workbench contribution | M32 | ported | [3 S] gap | check |',
];

test('omitted features contribute neither localized nor untranslated texts, including labels in shared modules', () => {
	const index = new Map([
		['Browser', [{ module: 'vs/workbench/contrib/preferences/browser/settingsLayout', key: 'browser' }]],
		['Remote', [{ module: 'vs/workbench/contrib/preferences/browser/settingsLayout', key: 'remote' }, { module: files, key: 'remote' }]],
		['Chat', [{ module: chat, key: 'title' }, { module: 'vs/workbench/contrib/preferences/browser/settingsLayout', key: 'chat' }]],
		['Sessions', [{ module: 'vs/workbench/browser/parts/sessions/browser', key: 'sessions' }]],
		['Open', [{ module: chat, key: 'open' }, { module: files, key: 'open' }]],
	]);
	const reference = {
		commandPalette: [{ id: 'chat.open', title: 'Open Chat', titleKey: chat + '#open', category: 'Unused', categoryKey: files + '#unused' }],
		nlsKeys: { MenubarViewMenu: { Open: chat + '#open' } },
	};
	const result = portStrings(index, reference, units, ['commands.register("chat.open", handler); "Chat" "Open" "Sessions" "Browser" "Remote"']);
	expect([...result.keys()].sort()).toEqual(['Open', 'Remote']);
	expect(result.get('Remote')?.keys).toEqual([{ module: files, key: 'remote' }]);
	expect(result.get('Open')).toEqual({ routed: false, keys: [{ module: files, key: 'open' }] });
});

test('only referenced commands, views and menu labels count, including generated focus commands and descriptions', () => {
	const reference = {
		commandPalette: [
			{ id: 'missing', title: 'Missing', titleKey: files + '#missing' },
			{ id: 'files.focus', title: 'Focus Files', titleKey: files + '#focus', description: 'Focus the view', descriptionKey: files + '#description' },
		],
		nlsKeys: { files: { Files: files + '#files' }, missing: { Hidden: files + '#hidden' }, MenubarFileMenu: { Open: files + '#open', Other: files + '#other' } },
	};
	const result = portStrings(new Map(), reference, units, [`#[cfg(test)]
mod tests;
// "missing"
localize_in("files", "Files");
(MenuId::MenubarFileMenu, None, "open", "Open", "group");
"Hidden"
#[cfg(test)]
mod tests_inline {
    "missing" "Other"
}`]);
	expect([...result.keys()].sort()).toEqual(['Files', 'Focus Files', 'Focus the view', 'Open']);
	expect([...result.values()].every(item => item.routed)).toBe(true);
});

test('a shared label counts once, with its display language key, and a similarly named unit stays in scope', () => {
	const index = new Map([['Open', [{ module: files, key: 'open' }]], ['Clone a remote repository', [{ module: chat.replace('/chat/', '/chatHistory/'), key: 'clone' }]]]);
	const result = portStrings(index, { commandPalette: [], nlsKeys: {} }, units, ['"Open" "Clone a remote repository" main_label("miOpen", "Open")']);
	expect(result.size).toBe(2);
	expect(result.get('Open')).toEqual({ routed: true, keys: [{ module: 'vs/platform/menubar/electron-main/menubar', key: 'miOpen' }] });
});

const empty = { commandPalette: [], nlsKeys: {} };
const copy = { module: files, key: 'copy' };
const index = new Map([['Copy Path', [copy]], ['Open {0}', [{ module: files, key: 'open' }]]]);

test('palette, scoped menu and untranslated secondary uses are independent sites', () => {
	const reference = {
		commandPalette: [
			{ id: 'copy', title: 'Copy Path', titleKey: files + '#copy' },
			{ id: 'unused', title: 'Unused', titleKey: files + '#unused' },
		],
		nlsKeys: { MenubarFileMenu: { 'Copy Path': files + '#menu' }, MenubarEditMenu: { 'Copy Path': files + '#wrong' } },
	};
	const sources = [{ file: 'menus.rs', text: `
		fn register_commands() { commands.register("copy", handler); execute("unused"); }
		fn unrelated() { execute("unused"); }
		const WORKBENCH_MENUS: &[Row] = &[
		  (MenuId::ExplorerContext, None, "copy", "Copy Path", "group"),
		  (MenuId::MenubarFileMenu, None, "copy", "Copy Path", "group"),
		];` }];
	const scan = () => inventory(index, reference, units, sources, { [files]: { copy: 'Kopiuj ścieżkę', menu: '' } });
	const sites = scan();
	expect(scan()).toEqual(sites);
	const counts = coverage(sites, { [files]: { copy: 'Kopiuj ścieżkę', menu: '' } });
	expect([counts.matched, counts.routed.length, counts.translated]).toEqual([3, 2, 1]);
	expect(sites.filter(site => site.english === 'Copy Path').map(site => [site.surface, site.status, site.keys])).toEqual([
		['ExplorerContext', 'missing lookup', [copy]],
		['MenubarFileMenu', 'missing pack entry', [{ module: files, key: 'menu' }]],
		['Command Palette', 'lookup', [copy]],
	]);
	expect(sites.some(site => site.english === 'Unused')).toBe(false);
});

test('balanced test bodies and comments do not swallow production code or move source locations', () => {
	const sources = [{ file: 'workbench/explorer.rs', text: `#[cfg(test)] mod tests;
		/* "Copy Path" /* nested */ */ // "Copy Path"
		#[cfg(test)] mod inline { fn check() { let s = "}"; label("Copy Path"); } }
		fn context_menu() { label(r#"Copy Path"#); } // "Copy Path"
		#[test] fn check() { label("Copy Path"); }` }];
	const sites = inventory(index, empty, units, sources);
	expect(sites).toHaveLength(1);
	expect(sites[0]).toMatchObject({ file: sources[0].file, line: 4, symbol: 'context_menu', issue: 770, english: 'Copy Path' });
});

test('formatted defaults, lookup arguments, identifiers and unmatched UI remain inspectable', () => {
	const sites = inventory(index, empty, units, [{ file: 'problems_view.rs', text: `
		fn render() {
			format!("Open {name}");
			crate::nls::localize_args("${files}#open", "Opening {0}", &[arg]);
			localize_formatted(Some("${files}#open"), "Open Folder");
			localize_key(Some("${files}#copy"), "Copy Path").replace("{0}", "Open {0}");
			label("Unindexed message");
			label("Ctrl+P");
			commands.register("editor.action.example", handler);
		}` }]);
	expect(sites.find(site => site.english === 'Open {name}')).toMatchObject({ issue: 776, dynamic: true, status: 'missing lookup', keys: index.get('Open {0}') });
	expect(sites.find(site => site.english === 'Opening {0}')).toMatchObject({ status: 'lookup', keys: index.get('Open {0}') });
	expect(sites.find(site => site.english === 'Open Folder')?.status).toBe('lookup');
	expect(sites.find(site => site.english === 'Open {0}')?.status).toBe('missing lookup');
	expect(sites.find(site => site.english === 'Unindexed message')?.status).toBe('review');
	expect(sites.find(site => site.english === 'Ctrl+P')?.status).toBe('invariant');
	expect(sites.find(site => site.english === 'editor.action.example')?.status).toBe('false positive');
});

test('all ten surface tickets receive candidates, including previously unmatched labels', () => {
	const files = ['quick_input', 'opener', 'explorer', 'diff_editor', 'settings', 'extensions', 'scm', 'terminal', 'debug', 'webview'];
	const sites = inventory(index, empty, units, files.map(file => ({ file: file + '.rs', text: 'fn show() { label("New Label"); }' })));
	expect(sites.map(site => site.issue)).toEqual([768, 769, 770, 771, 772, 773, 774, 775, 776, 777]);
});

test('scoped constants resolve by module and pack gaps use the exact lookup key', () => {
	const reference = { commandPalette: [], nlsKeys: { files: { 'Copy Path': files + '#menu' }, other: { 'Copy Path': files + '#copy' } } };
	const sites = inventory(index, reference, units, [
		{ file: 'files.rs', text: 'pub const VIEW: &str = "files";' },
		{ file: 'other.rs', text: 'pub const VIEW: &str = "other";' },
		{ file: 'view.rs', text: 'fn title() { localize_in(files::VIEW, "Copy Path"); localize_key(None, "Copy Path"); }' },
	], { [files]: { copy: 'Kopiuj ścieżkę' } });
	expect(sites.filter(site => site.english === 'Copy Path').map(site => site.status)).toEqual(['missing pack entry', 'lookup']);
});

test('action_title keys apply to tooltips independently of shared context menu titles', () => {
	const reference = { commandPalette: [], nlsKeys: { terminal: { Terminal: 'vs/workbench/contrib/terminal/common/terminalStrings#terminal' } } };
	const sources = [{ file: 'workbench/hover.rs', text: `
		fn action_title(command: &str, title: &str) {
			let key = match (command, title) {
				("files.copy", "Copy Path") => "${files}#copy",
				("toggleTerminal", _) => return crate::nls::localize_in("terminal", title),
				_ => return title,
			};
			crate::nls::localize_key(Some(key), title)
		}
		fn context_menu() { menu("files.copy", "Copy Path"); }` }];
	const sites = inventory(index, reference, units, sources, { [files]: { copy: 'Kopiuj ścieżkę' } });
	expect(sites.filter(site => site.english === 'Copy Path').map(site => site.status)).toEqual(['lookup', 'missing lookup']);
	expect(sites.find(site => site.english === 'Terminal')).toMatchObject({ surface: 'Action Tooltip', issue: 775, status: 'missing pack entry' });
	expect(portStrings(index, reference, units, [sources[0].text]).get('Copy Path')).toEqual({ routed: true, keys: [copy] });
});

test('keyboard layout names remain invariant while matching commands are still reviewed', () => {
	const sites = inventory(new Map([['Delete', [{ module: files, key: 'delete' }]]]), { commandPalette: [], nlsKeys: {} }, [], [
		{ file: 'app/keybindings/key_codes.rs', text: 'pub const KEY_CODES: [&str; 1] = ["Delete"];' },
		{ file: 'app/actions.rs', text: 'fn delete() { button("Delete"); }' },
	]);
	expect(sites.map(site => site.status)).toEqual(['invariant', 'missing lookup']);
});

test('editor and core schema tables use their explicit keys and retain unknown keys for review', () => {
	const sites = inventory(index, empty, units, [
		{ file: 'app/command_palette.rs', text: `const EDITOR_ACTIONS: &[Row] = &[("copy.path", "Copy Path", "${files}#action", None)];` },
		{ file: 'app/default_settings/messages.rs', text: `const SETTINGS: &[Row] = &[("a.setting", "${files}#copy", "", &["${files}#missing", "${chat}#ignored"])];` },
	], { [files]: { copy: 'Kopiuj ścieżkę' } });
	expect(sites.filter(site => site.keys.length).map(site => [site.status, site.keys[0].key])).toEqual([
		['missing pack entry', 'action'], ['lookup', 'copy'], ['review', 'missing'],
	]);
});

test('removed session accessibility hints do not exclude persistent terminal sessions', () => {
	const omitted = ['| workbench/contrib/sessions | workbench contribution |  | removed |  | decision |'];
	const sites = inventory(new Map(), empty, omitted, [{ file: 'app/schema.rs', text: `
		localize_key(Some("vs/workbench/contrib/accessibility/browser/accessibilityConfiguration#verbosity.sessionWorkspaceEditor"), "Workspace editor");
		localize_key(Some("vs/workbench/contrib/terminal/common/terminalConfiguration#terminal.integrated.enablePersistentSessions"), "Persistent sessions");` }]);
	expect(sites.map(site => site.english)).toEqual(['Persistent sessions']);
});

test('removed TOC entries stay excluded when a different feature uses the same text', () => {
	const labels = new Map([['Appearance', [{ module: files, key: 'appearance' }]], ['Browser', [{ module: files, key: 'browser' }]]]);
	const sites = inventory(labels, empty, units, [{ file: 'app/settings_editor.rs', text: `
		const TOC_DATA: &[TocNode] = &[
			leaf("workbench/browser", || "Browser".into(), &[]),
			leaf("chat/appearance", || "Appearance".into(), &[]),
			leaf("workbench/appearance", || "Appearance".into(), &[]),
		];` }]);
	expect(sites.filter(site => site.status === 'missing lookup').map(site => site.english)).toEqual(['Appearance']);
});

test('menu title overrides apply only to the registered scope and count once', () => {
	const sites = inventory(index, empty, units, [{ file: 'app/menus.rs', text: `
		const APPEARANCE_TOGGLES: [ToggleRow; 2] = [
			(MenuId::First, "copy", "Copy Path", "", 0., "", ""),
			(MenuId::Second, "copy", "Copy Path", "", 0., "", ""),
		];
		fn build_workbench_menus() {
			match (menu, title) {
				(MenuId::First, "Copy Path") => crate::nls::localize_key(Some("${files}#first"), title),
				_ => crate::nls::localize_in(scope, title),
			}
		}` }]);
	expect(sites.filter(site => site.english === 'Copy Path').map(site => [site.status, site.keys[0].key])).toEqual([
		['lookup', 'first'], ['missing lookup', 'copy'],
	]);
});

test('invariant CLI help and schema types leave matching UI and validation labels in scope', () => {
	const labels = new Map([['Options', [copy]], ['string', [copy]]]);
	const sites = inventory(labels, empty, units, [
		{ file: 'app/argv.rs', text: 'const HELP_CATEGORIES: [&str; 1] = ["Options"];' },
		{ file: 'app/settings_editor.rs', text: 'fn value_type() { has("string"); } fn button() { label("Options"); label("string"); }' },
	]);
	expect(sites.map(site => site.status)).toEqual(['invariant', 'invariant', 'missing lookup', 'missing lookup']);
});

test('translator comments before and after the key retain their module and message', () => {
	const messages = indexMessages([[files, `
		localize({ comment: ['{0} is a file'], key: 'before' }, "Open {0}");
		localize2({ key: "after", comment: ["{0} is a file"] }, 'Open {0}');
	`]]);
	expect(messages.get('Open {0}')).toEqual([{ module: files, key: 'before' }, { module: files, key: 'after' }]);
});

test('static lifetimes keep their enclosing symbol and editor action preconditions are metadata', () => {
	const sites = inventory(index, empty, units, [{ file: 'app/command_palette.rs', text: `
		const fn label() -> &'static str { "Copy Path" }
		const EDITOR_ACTIONS: &[Row] = &[("go", "Copy Path", "${files}#action", Some("a && b"))];` }]);
	expect(sites.find(site => site.status === 'missing lookup')?.symbol).toBe('label');
	expect(sites.find(site => site.english === 'a && b')?.status).toBe('false positive');
});

test('protocol values and menu groups leave same-named UI labels in scope', () => {
	const sites = inventory(index, empty, units, [
		{ file: 'app/main_thread_commands.rs', text: 'fn route() { rpc("$showMessage"); }' },
		{ file: 'app/diagnostics.rs', text: 'const CONFIG_FILE_PATTERNS: &[&str] = &["Copy Path"]; fn label() { show("Copy Path"); }' },
		{ file: 'app/timeline_view.rs', text: 'fn timeline_menus() { add(MenuId::TimelineTitle, entry, title, "Copy Path", 0., Some("when")); }' },
		{ file: 'app/outline_actions.rs', text: 'fn outline_menus() { add("id", "' + files + '#copy", "Copy Path", "navigation", 0.); }' },
	]);
	expect(sites.find(site => site.english === '$showMessage')?.status).toBe('invariant');
	expect(sites.filter(site => site.english === 'Copy Path').map(site => site.status)).toEqual([
		'invariant', 'missing lookup', 'false positive', 'lookup',
	]);
});

test('two routed tooltip callers replace one mapping arm without claiming another command', () => {
	const sites = inventory(index, empty, units, [
		{ file: 'app/view.rs', text: 'fn toolbar() { action_hover("Copy Path", "files.copy", opts); action_hover("Copy Path", "other", opts); peek_action("copy", "Copy Path", "files.copy", cx); }' },
		{ file: 'app/hover.rs', text: 'fn action_title() { match pair { ("files.copy", "Copy Path") => "' + files + '#copy" } }' },
	]);
	expect(sites.filter(site => site.english === 'Copy Path').map(site => site.status)).toEqual(['lookup', 'missing lookup', 'lookup']);
});

test('watermark titles keep the key on their own row and skip removed chat', () => {
	const sites = inventory(index, empty, units, [{ file: 'app/editor_group_watermark.rs', text:
		'const OTHER_ENTRIES: &[Entry] = &[("Copy Path", "cmd", "icon", "' + files + '#copy"), ("Chat", "cmd2", "icon", "' + chat + '#chat")];' }]);
	expect(sites.filter(site => site.status === 'lookup').map(site => site.english)).toEqual(['Copy Path']);
	expect(sites.some(site => site.english === 'Chat')).toBe(false);
});

test('focus commands use the view template while removed view contributions stay out', () => {
	const reference = { commandPalette: [
		{ id: 'output.focus', title: 'Focus on Output View', description: 'Focus on Output View' },
		{ id: 'copilot.focus', title: 'Focus on Chat View' },
	], nlsKeys: { copilot: { Chat: chat + '#chat' } } };
	const sites = inventory(index, reference, units, [{ file: 'app/views.rs', text: 'fn views() { register("output.focus"); register("copilot.focus"); }' }]);
	expect(sites.filter(site => site.status === 'lookup').map(site => site.keys[0].key)).toEqual(['focus view', 'focus view']);
});
