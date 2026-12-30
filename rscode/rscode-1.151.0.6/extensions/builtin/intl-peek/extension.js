const vscode = require('vscode');
const { findKeyRefs, flag, flatten, jsonEntry, keyBeingTyped, keysFor, keysToOffer, languageName, localeFolders, placeInLayout, walkSymbols, withDefaultFirst } = require('./lib');

const languages = ['typescript', 'typescriptreact', 'javascript', 'javascriptreact', 'vue', 'svelte', 'html'];
const autodetectGlob = `**/{${localeFolders.join(',')}}/**/*.json`;
const builtFolders = /(?:^|\/)(?:node_modules|dist|build|out|\.[^/]+)\//;
const excludeGlob = '**/{node_modules,dist,build,out,.*}/**';

let files = new Map();
let locales = [];
// Per locale, each message key and group with its file; a group has no value.
let messages = new Map();
// The first load, which waits for a document that translates: a project without translations is never searched.
let loading;
let watcher;
let loads = 0;
let indexTimer;

const diagnostics = vscode.languages.createDiagnosticCollection('intl-peek');
// VS Code has no API to replace text, so CSS smuggled through textDecoration hides the key and `before` shows the value.
const inlineValue = vscode.window.createTextEditorDecorationType({
	textDecoration: 'none; display: none;',
	before: { color: new vscode.ThemeColor('editorCodeLens.foreground'), fontStyle: 'italic' },
});
const progressChanged = new vscode.EventEmitter();
const refsByDocument = new WeakMap();

exports.activate = context => {
	context.subscriptions.push(
		diagnostics,
		inlineValue,
		progressChanged,
		vscode.window.registerTreeDataProvider('intl-peek.progress', { onDidChangeTreeData: progressChanged.event, getChildren, getTreeItem }),
		vscode.commands.registerCommand('intl-peek.openKey', openKey),
		vscode.commands.registerCommand('intl-peek.addTranslation', addTranslation),
		{ dispose: () => { watcher?.dispose(); clearTimeout(indexTimer); } },
		vscode.workspace.onDidChangeConfiguration(event => {
			if (loading && event.affectsConfiguration('intl-peek')) {
				loading = load();
			}
		}),
		vscode.window.onDidChangeVisibleTextEditors(refreshAll),
		vscode.window.onDidChangeTextEditorSelection(event => locales.length && decorate(event.textEditor)),
		vscode.workspace.onDidChangeTextDocument(event => locales.length && refreshDocument(event.document)),
		vscode.workspace.onDidOpenTextDocument(refreshDocument),
		vscode.workspace.onDidCloseTextDocument(document => diagnostics.delete(document.uri)),
		vscode.languages.registerHoverProvider(languages, { provideHover }),
		vscode.languages.registerDefinitionProvider(languages, { provideDefinition }),
		vscode.languages.registerCompletionItemProvider(languages, { provideCompletionItems }, "'", '"', '`', '.', ':'),
	);
	refreshAll();
};

function settings() {
	const config = vscode.workspace.getConfiguration('intl-peek');
	return {
		localesPath: config.get('localesPath', '').replace(/^\.?\/+|\/+$/g, ''),
		displayLocale: config.get('displayLocale', '') || vscode.env.language,
	};
}

async function load() {
	const id = ++loads;
	const { localesPath } = settings();
	const glob = localesPath ? `${localesPath}/**/*.json` : autodetectGlob;
	watcher?.dispose();
	watcher = vscode.workspace.createFileSystemWatcher(glob);
	const reload = async uri => {
		await loadLocaleFile(uri, localesPath, files);
		indexSoon();
	};
	watcher.onDidCreate(reload);
	watcher.onDidChange(reload);
	watcher.onDidDelete(uri => {
		files.delete(uri.toString());
		indexSoon();
	});
	const uris = await vscode.workspace.findFiles(glob, localesPath ? '**/node_modules/**' : excludeGlob);
	const found = new Map();
	await Promise.all(uris.map(uri => loadLocaleFile(uri, localesPath, found)));
	if (id === loads) {
		files = found;
		indexLocales();
	}
}

async function loadLocaleFile(uri, localesPath, into) {
	const path = vscode.workspace.asRelativePath(uri, false);
	const place = (localesPath || !builtFolders.test(path)) && placeInLayout(path, localesPath);
	if (!place) {
		return;
	}
	let content;
	try {
		content = JSON.parse(new TextDecoder().decode(await vscode.workspace.fs.readFile(uri)));
	} catch {
		// A half-typed JSON file keeps its last good keys, so diagnostics do not flash "missing" on every save.
		return;
	}
	const values = new Map();
	const groups = new Set();
	flatten(content, place.prefix, values, groups);
	into.set(uri.toString(), { uri, ...place, values, groups });
}

// A branch switch changes many message files at once.
function indexSoon() {
	clearTimeout(indexTimer);
	indexTimer = setTimeout(indexLocales, 50);
}

function indexLocales() {
	messages = new Map();
	for (const file of files.values()) {
		const known = messages.get(file.locale) ?? new Map();
		messages.set(file.locale, known);
		for (const [key, value] of file.values) {
			if (known.get(key)?.value === undefined) {
				known.set(key, { file, key, value });
			}
		}
		for (const key of file.groups) {
			if (!known.has(key)) {
				known.set(key, { file, key });
			}
		}
	}
	locales = withDefaultFirst([...messages.keys()], settings().displayLocale);
	void vscode.commands.executeCommand('setContext', 'intl-peek.hasLocales', locales.length > 0);
	progressChanged.fire();
	refreshAll();
}

function lookup(locale, keys) {
	const known = messages.get(locale);
	const key = keys.find(key => known?.has(key));
	return key === undefined ? undefined : known.get(key);
}

function refsOf(document) {
	const cached = refsByDocument.get(document);
	if (cached?.version === document.version) {
		return cached.refs;
	}
	const refs = findKeyRefs(document.getText(), document.languageId);
	refsByDocument.set(document, { version: document.version, refs });
	return refs;
}

function refreshAll() {
	vscode.workspace.textDocuments.forEach(refreshDocument);
}

function refreshDocument(document) {
	if (!languages.includes(document.languageId)) {
		return;
	}
	const refs = refsOf(document);
	if (!loading) {
		if (refs.length) {
			loading = load();
		}
		return;
	}
	const found = [];
	// The committed side of a diff would list each problem of its file again.
	for (const ref of document.uri.scheme === 'git' ? [] : refs) {
		const missing = locales.filter(locale => !lookup(locale, ref.keys));
		if (missing.length) {
			const diagnostic = new vscode.Diagnostic(rangeOf(document, ref), `Missing in ${missing.join(', ')}: ${ref.keys[0]}`, vscode.DiagnosticSeverity.Warning);
			diagnostic.source = 'intl-peek';
			found.push(diagnostic);
		}
	}
	diagnostics.set(document.uri, found);
	vscode.window.visibleTextEditors.filter(editor => editor.document === document).forEach(decorate);
}

function rangeOf(document, { start, end }) {
	return new vscode.Range(document.positionAt(start), document.positionAt(end));
}

// Keys on a line with a cursor or selection stay visible, so they can be edited.
function decorate(editor) {
	const { document, selections } = editor;
	if (!languages.includes(document.languageId)) {
		return;
	}
	const inline = [];
	for (const ref of refsOf(document)) {
		const value = locales.length && lookup(locales[0], ref.keys)?.value;
		if (!value) {
			continue;
		}
		const range = rangeOf(document, ref);
		if (!selections.some(selection => selection.start.line <= range.start.line && range.end.line <= selection.end.line)) {
			inline.push({ range, renderOptions: { before: { contentText: shorten(value) } } });
		}
	}
	editor.setDecorations(inlineValue, inline);
}

function shorten(value) {
	const line = value.replace(/\s+/g, ' ');
	return line.length > 40 ? `${line.slice(0, 39)}…` : line;
}

function refAt(document, position) {
	const offset = document.offsetAt(position);
	return refsOf(document).find(ref => ref.start <= offset && offset <= ref.end);
}

function provideHover(document, position) {
	const ref = locales.length ? refAt(document, position) : undefined;
	if (!ref) {
		return undefined;
	}
	const markdown = new vscode.MarkdownString();
	for (const locale of locales) {
		const found = lookup(locale, ref.keys);
		markdown.appendMarkdown(`${flag(locale)} **${languageName(locale)}** `);
		if (found?.value !== undefined) {
			markdown.appendText(found.value);
		} else {
			markdown.appendMarkdown(found ? '_group_' : '_missing_');
		}
		markdown.appendMarkdown('  \n');
	}
	return new vscode.Hover(markdown, rangeOf(document, ref));
}

function provideDefinition(document, position) {
	const ref = locales.length ? refAt(document, position) : undefined;
	return ref && keyLocation(ref.keys, locales.find(locale => lookup(locale, ref.keys)) ?? locales[0]);
}

async function keyLocation(keys, locale) {
	const place = placeOf(keys, locale);
	if (!place) {
		return undefined;
	}
	// A key missing from the file resolves to its deepest existing parent, where it would be added.
	const { symbol } = await findSymbol(place);
	return new vscode.Location(place.file.uri, symbol?.selectionRange ?? new vscode.Position(0, 0));
}

// The file that holds one of `keys` in `locale`, else the one it belongs in.
function placeOf(keys, locale) {
	const found = lookup(locale, keys);
	if (found) {
		return found;
	}
	const ofLocale = [...files.values()].filter(file => file.locale === locale);
	for (const key of keys) {
		const file = ofLocale.find(file => !file.prefix || key.startsWith(`${file.prefix}.`));
		if (file) {
			return { file, key };
		}
	}
	return undefined;
}

async function findSymbol({ file, key }) {
	// The first JSON file of a window starts its symbol provider, which the command does not wait for.
	await vscode.extensions.getExtension('vscode.json-language-features')?.activate();
	const symbols = await vscode.commands.executeCommand('vscode.executeDocumentSymbolProvider', file.uri) ?? [];
	return walkSymbols(symbols, (file.prefix ? key.slice(file.prefix.length + 1) : key).split('.'));
}

async function openKey(key, locale) {
	const location = await keyLocation([key], locale);
	if (location) {
		await vscode.window.showTextDocument(location.uri, { selection: location.range });
	}
}

// Writes the default locale's value into `locale`'s file and selects it for overtyping; the user saves.
async function addTranslation({ key, locale }) {
	const place = placeOf([key], locale);
	if (!place) {
		return void vscode.window.showWarningMessage(`Intl Peek: no ${locale} message file for ${key}`);
	}
	const document = await vscode.workspace.openTextDocument(place.file.uri);
	const found = await findSymbol(place);
	if (found.rest.length && found.symbol && found.symbol.kind !== vscode.SymbolKind.Module) {
		return void vscode.window.showWarningMessage(`Intl Peek: ${found.symbol.name} in ${locale} is a value, not a group`);
	}
	const value = lookup(locales[0], [key])?.value ?? '';
	const { range, text } = translationEdit(document, found, value);
	const edit = new vscode.WorkspaceEdit();
	edit.replace(document.uri, range, text);
	await vscode.workspace.applyEdit(edit);
	const start = document.offsetAt(range.start) + text.lastIndexOf(JSON.stringify(value)) + 1;
	const end = start + JSON.stringify(value).length - 2;
	await vscode.window.showTextDocument(document, { selection: rangeOf(document, { start, end }) });
}

// Replaces an empty value, appends after the last property of the deepest existing group, or fills an empty group.
function translationEdit(document, { symbol, children, depth, rest }, value) {
	const unit = /^[ \t]+/m.exec(document.getText())?.[0] ?? '\t';
	if (!rest.length) {
		return { range: symbol.range, text: jsonEntry([symbol.name], value, unit, depth) };
	}
	const entry = jsonEntry(rest, value, unit, depth + 1);
	const last = children.at(-1);
	if (last) {
		return { range: new vscode.Range(last.range.end, last.range.end), text: `,\n${unit.repeat(depth + 1)}${entry}` };
	}
	const brace = symbol ? symbol.range.end.translate(0, -1) : document.positionAt(document.getText().lastIndexOf('}'));
	return { range: new vscode.Range(brace, brace), text: `\n${unit.repeat(depth + 1)}${entry}\n${unit.repeat(depth)}` };
}

function getChildren(node) {
	return node ? missingKeys(node.locale).map(key => ({ locale: node.locale, key })) : locales.map(locale => ({ locale }));
}

function getTreeItem({ locale, key }) {
	if (key) {
		const item = new vscode.TreeItem(key);
		const value = lookup(locales[0], [key])?.value ?? '';
		item.description = shorten(value);
		item.tooltip = value;
		item.contextValue = 'missingKey';
		item.command = { title: 'Open Key', command: 'intl-peek.openKey', arguments: [key, locale] };
		return item;
	}
	const total = referenceKeys(locale).length;
	const item = new vscode.TreeItem(`${flag(locale)} ${languageName(locale)}`);
	item.tooltip = locale;
	if (locale === locales[0]) {
		item.description = `${total} keys, default`;
		return item;
	}
	const missing = missingKeys(locale).length;
	const percent = total ? Math.floor(((total - missing) / total) * 100) : 100;
	item.description = `${total - missing}/${total} (${percent}%)`;
	if (missing) {
		item.collapsibleState = vscode.TreeItemCollapsibleState.Collapsed;
	}
	return item;
}

// The translated keys of the default locale, without the plural forms `locale` does not use.
function referenceKeys(locale) {
	const translated = [...messages.get(locales[0]).values()].filter(message => message.value);
	return keysFor(locale, translated.map(message => message.key));
}

// An empty string counts as untranslated.
function missingKeys(locale) {
	return referenceKeys(locale).filter(key => !lookup(locale, [key])?.value);
}

async function provideCompletionItems(document, position) {
	const typing = keyBeingTyped(document.getText(), document.offsetAt(position), document.languageId);
	if (!typing) {
		return undefined;
	}
	await (loading ??= load());
	const range = new vscode.Range(position.translate(0, -typing.typed.length), position);
	const items = [];
	for (const file of files.values()) {
		if (file.locale !== locales[0]) {
			continue;
		}
		for (const [label, value] of keysToOffer(typing, file)) {
			const item = new vscode.CompletionItem(label, vscode.CompletionItemKind.Text);
			item.detail = value;
			item.range = range;
			items.push(item);
		}
	}
	return items;
}
