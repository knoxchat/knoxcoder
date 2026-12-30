import { expect, mock, test } from 'bun:test';

type Position = { offset: number; line: number };
type Listener = (event: unknown) => unknown;

const files = new Map<string, string>();
const contexts = new Map<string, unknown>();
const reported = new Map<string, string[]>();
const listeners: Record<string, Listener> = {};
const on = (name: string) => (listener: Listener) => (listeners[name] = listener, { dispose() {} });
let jsonActive = false;
let searches = 0;
let tree: { getChildren(node?: unknown): unknown[]; getTreeItem(node: unknown): Record<string, unknown> };
let define: (document: unknown, position: { offset: number }) => Promise<{ uri: { path: string }; range: unknown }>;
const window = { visibleTextEditors: [] as ReturnType<typeof editorOf>[] };
const documents: ReturnType<typeof documentOf>[] = [];

mock.module('vscode', () => ({
	EventEmitter: class { fire() {} dispose() {} },
	ThemeColor: class {},
	Range: class { constructor(readonly start: Position, readonly end: Position) {} },
	Position: class { constructor(readonly line: number, readonly character: number) {} },
	Location: class { constructor(readonly uri: unknown, readonly range: unknown) {} },
	Diagnostic: class { constructor(readonly range: unknown, readonly message: string) {} },
	DiagnosticSeverity: { Warning: 1 },
	TreeItem: class { constructor(readonly label: string) {} },
	TreeItemCollapsibleState: { Collapsed: 1 },
	env: { language: 'en' },
	commands: {
		registerCommand: () => ({ dispose() {} }),
		executeCommand: async (command: string, key: string, value: unknown) => command === 'setContext' ? void contexts.set(key, value) : jsonActive ? [{ name: 'auth', selectionRange: 'auth in en.json', children: [] }] : [],
	},
	extensions: { getExtension: () => ({ activate: async () => void (jsonActive = true) }) },
	window: Object.assign(window, {
		createTextEditorDecorationType: () => ({ dispose() {} }),
		registerTreeDataProvider: (_: string, provider: typeof tree) => (tree = provider, { dispose() {} }),
		onDidChangeVisibleTextEditors: on('editors'),
		onDidChangeTextEditorSelection: on('selection'),
	}),
	languages: {
		createDiagnosticCollection: () => ({ set: (uri: { path: string }, found: { message: string }[]) => reported.set(uri.path, found.map(({ message }) => message)), delete() {}, dispose() {} }),
		registerHoverProvider: () => ({ dispose() {} }),
		registerDefinitionProvider: (_: unknown, provider: { provideDefinition: typeof define }) => (define = provider.provideDefinition, { dispose() {} }),
		registerCompletionItemProvider: () => ({ dispose() {} }),
	},
	workspace: {
		textDocuments: documents,
		getConfiguration: () => ({ get: (_: string, fallback: unknown) => fallback }),
		createFileSystemWatcher: () => ({ onDidCreate: on('created'), onDidChange: on('changed'), onDidDelete: on('deleted'), dispose() {} }),
		findFiles: async () => (searches++, [...files.keys()].map(uriOf)),
		asRelativePath: (uri: { path: string }) => uri.path,
		fs: { readFile: async (uri: { path: string }) => new TextEncoder().encode(files.get(uri.path)) },
		onDidChangeConfiguration: on('configuration'),
		onDidChangeTextDocument: on('text'),
		onDidOpenTextDocument: on('open'),
		onDidCloseTextDocument: on('close'),
	},
}));

const uriOf = (path: string, scheme = 'file') => ({ path, scheme, toString: () => path });

function documentOf(path: string, text: string) {
	return { uri: uriOf(path), languageId: 'typescriptreact', version: 1, getText: () => text, offsetAt: (position: Position) => position.offset, positionAt: (offset: number): Position => ({ offset, line: text.slice(0, offset).split('\n').length - 1 }) };
}

function editorOf(document: ReturnType<typeof documentOf>, line: number) {
	const shown: string[] = [];
	const setDecorations = (_: unknown, options: { renderOptions: { before: { contentText: string } } }[]) => void shown.splice(0, shown.length, ...options.map(option => option.renderOptions.before.contentText));
	return { document, selections: [{ start: { line }, end: { line } }], setDecorations, shown };
}

const settled = () => new Promise(resolve => setTimeout(resolve, 80));

files.set('messages/en.json', '{ "auth": { "title": "Sign In", "lead": "Welcome" } }');
files.set('messages/de.json', '{ "auth": { "title": "Anmelden", "lead": "" } }');
files.set('messages/chat.json', '{ "auth": "a fixture" }');
documents.push(documentOf('plain.tsx', 'export const plain = 1'));
require('./extension.js').activate({ subscriptions: [] });

test('a project without translations is not searched', async () => {
	await settled();
	expect(searches).toBe(0);
});

test('shows values, missing keys and progress once a document translates', async () => {
	const document = documentOf('login.tsx', "const t = useTranslations('auth')\nt('title')\nt('lead')\nt('gone')");
	const editor = editorOf(document, 2);
	documents.push(document);
	window.visibleTextEditors = [editor];
	listeners.open(document);
	await settled();
	expect(searches).toBe(1);
	expect(contexts.get('intl-peek.hasLocales')).toBe(true);
	// The key on the cursor's line stays.
	expect(editor.shown).toEqual(['Sign In']);
	expect(reported.get('login.tsx')).toEqual(['Missing in en, de: auth.gone']);
	expect(tree.getChildren()).toEqual([{ locale: 'en' }, { locale: 'de' }]);
	expect(tree.getTreeItem({ locale: 'de' }).description).toBe('1/2 (50%)');
	expect(tree.getChildren({ locale: 'de' })).toEqual([{ locale: 'de', key: 'auth.lead' }]);
	listeners.open({ ...document, uri: uriOf('committed.tsx', 'git') });
	expect(reported.get('committed.tsx')).toEqual([]);
	const { uri, range } = await define(document, { offset: document.getText().indexOf('gone') });
	expect(uri.path).toBe('messages/en.json');
	expect(range).toBe('auth in en.json');
});

test('follows a message file, and keeps its last good keys while it does not parse', async () => {
	files.set('messages/en.json', '{ "auth": {');
	await listeners.changed(uriOf('messages/en.json'));
	await settled();
	expect(window.visibleTextEditors[0].shown).toEqual(['Sign In']);
	files.set('messages/en.json', '{ "auth": { "title": "Log In", "gone": "Back" } }');
	await listeners.changed(uriOf('messages/en.json'));
	await settled();
	expect(window.visibleTextEditors[0].shown).toEqual(['Log In', 'Back']);
	for (const path of ['messages/en.json', 'messages/de.json']) {
		listeners.deleted(uriOf(path));
	}
	await settled();
	expect(window.visibleTextEditors[0].shown).toEqual([]);
	expect(reported.get('login.tsx')).toEqual([]);
});
