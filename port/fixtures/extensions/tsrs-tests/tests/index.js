const assert = require('node:assert/strict');
const vscode = require('vscode');
const { execFileSync } = require('node:child_process');
const { realpathSync } = require('node:fs');

const file = name => vscode.Uri.joinPath(vscode.workspace.workspaceFolders[0].uri, name);
const open = async name => vscode.window.showTextDocument(await vscode.workspace.openTextDocument(file(name)));
const ran = name => console.log(`tsrs check: ${name}`);

async function until(what, check, attempts = 120) {
	for (let attempt = 0; attempt < attempts; attempt++) {
		const result = await check();
		if (result) return result;
		await new Promise(resolve => setTimeout(resolve, 250));
	}
	assert.fail(`timed out: ${what}`);
}

const mdxWord = new vscode.Position(4, 2);
async function mdxHasTypes() {
	const hovers = await vscode.commands.executeCommand('vscode.executeHoverProvider', file('mdx-smoke.mdx'), mdxWord);
	return hovers.flatMap(hover => hover.contents).some(content => (content.value ?? content).includes('"hello"'));
}

// MDX comes first: opening an .mdx file alone starts tsrs, and the tsserver handoff at the end stops it.
async function checkMdx() {
	const editor = await open('mdx-smoke.mdx');
	const { document } = editor;
	assert.equal(document.languageId, 'mdx');
	await until('types in MDX', mdxHasTypes);
	await until('the MDX heading', async () => (await vscode.commands.executeCommand('vscode.executeDocumentSymbolProvider', document.uri))?.some(symbol => symbol.name === 'Heading'));
	const definitions = await vscode.commands.executeCommand('vscode.executeDefinitionProvider', document.uri, mdxWord);
	assert(definitions.some(item => (item.uri ?? item.targetUri).path.endsWith('/mdx-lib.js')), 'missing MDX definition');
	editor.selection = new vscode.Selection(2, 2, 2, 9);
	await vscode.commands.executeCommand('mdx.toggleStrong');
	assert.equal(document.lineAt(2).text, '# **Heading**');
	await vscode.commands.executeCommand('workbench.action.files.revert');
	console.log('ok mdx types, definition, symbols and toggle command');
}

exports.run = async () => {
	await checkMdx();
	const uri = file('tsrs-smoke.ts');
	await open('tsrs-smoke.ts');
	const expected = realpathSync(vscode.extensions.getExtension('vscode.typescript-language-features').extensionPath + '/tsrs/tsrs');
	const children = () => execFileSync('ps', ['-axo', 'ppid=,pid=,command='], { encoding: 'utf8' }).split('\n')
		.map(line => line.trim().match(/^(\d+)\s+(\d+)\s+(.*)$/)).filter(match => Number(match?.[1]) === process.pid)
		.map(match => ({ pid: match[2], command: match[3] }));
	const tsrs = () => children().filter(child => child.command.startsWith(expected + ' --lsp'));
	const noTsserver = when => assert(!children().some(child => child.command.includes('tsserver.js')), `tsserver runs after ${when}`);
	const hasTypeError = () => vscode.languages.getDiagnostics(uri).some(d => Number(d.code?.value ?? d.code) === 2322);
	const commands = () => vscode.commands.getCommands(true);

	await until('TS2322', hasTypeError);
	const servers = tsrs();
	assert.equal(servers.length, 1, JSON.stringify(children()));
	const settings = vscode.workspace.getConfiguration();
	assert(settings.inspect('typescript.tsdk').workspaceValue, 'the workspace sets no typescript.tsdk');
	noTsserver('startup with a workspace typescript.tsdk');
	const results = await vscode.commands.executeCommand('vscode.executeCompletionItemProvider', uri, new vscode.Position(1, 6));
	assert(results.items.some(item => (item.label.label ?? item.label) === 'toUpperCase'), 'missing string completion');
	const definitions = await vscode.commands.executeCommand('vscode.executeDefinitionProvider', uri, new vscode.Position(1, 2));
	assert(definitions.some(item => (item.range ?? item.targetSelectionRange).start.line === 0), 'missing definition');
	ran('diagnostics, completion, definition');

	const jsx = await open('tsrs-smoke.tsx');
	const end = jsx.document.positionAt(jsx.document.getText().length);
	jsx.selection = new vscode.Selection(end, end);
	await vscode.commands.executeCommand('type', { text: '>' });
	await until('closing tag', () => jsx.document.getText().endsWith('<div></div>'), 40);
	ran('closing tag');

	const source = await open('tsrs-source.ts');
	const wholeFile = new vscode.Range(0, 0, source.document.lineCount, 0);
	const hints = await vscode.commands.executeCommand('vscode.executeInlayHintProvider', source.document.uri, wholeFile);
	const labels = hints.map(hint => typeof hint.label === 'string' ? hint.label : hint.label.map(part => part.value).join(''));
	assert(labels.some(label => label.includes('string')), `typescript.inlayHints.variableTypes.enabled is ignored: ${JSON.stringify(labels)}`);
	ran('user setting');

	for (const id of ['typescript.goToSourceDefinition', 'typescript.sortImports', 'javascript.sortImports', 'typescript.removeUnusedImports', 'javascript.removeUnusedImports']) {
		assert((await commands()).includes(id), `missing command ${id}`);
	}
	const greet = source.document.positionAt(source.document.getText().lastIndexOf('greet'));
	source.selection = new vscode.Selection(greet, greet);
	await vscode.commands.executeCommand('typescript.goToSourceDefinition');
	await until('source definition', () => vscode.window.activeTextEditor?.document.uri.path.endsWith('/node_modules/tsrs-pkg/index.js'), 40);
	ran('source definition');

	await open('tsrs-source.ts');
	const tasks = await vscode.tasks.fetchTasks({ type: 'typescript' });
	assert(tasks.some(task => task.definition.tsconfig === 'tsconfig.json' && !task.definition.option), JSON.stringify(tasks.map(task => task.definition)));
	noTsserver('fetchTasks');
	ran('build task');

	for (const folder of ['a', 'b', 'a']) {
		await open(`${folder}/${folder}.ts`);
		await vscode.commands.executeCommand('typescript.goToProjectConfig');
		await until(`${folder}/tsconfig.json`, () => vscode.window.activeTextEditor?.document.uri.path === file(`${folder}/tsconfig.json`).path, 40);
	}
	assert.equal(vscode.window.tabGroups.all.length, 1);
	noTsserver('goToProjectConfig');
	ran('project config');

	await vscode.commands.executeCommand('typescript.findAllFileReferences', file('tsrs-shared-b.ts'));
	await vscode.commands.executeCommand('references-view.next');
	await until('the reference to tsrs-shared-b.ts', () => vscode.window.activeTextEditor?.document.uri.path === file('tsrs-copy.ts').path, 40);
	assert.equal(vscode.window.activeTextEditor.selection.start.line, 0);
	noTsserver('findAllFileReferences');
	ran('file references');

	// tsrs-shared-a.ts exports `shared` too, `local` is not exported, and `before` was missing before the paste.
	const copied = await open('tsrs-copy.ts');
	copied.selection = new vscode.Selection(2, 0, 2, copied.document.lineAt(2).text.length);
	await vscode.commands.executeCommand('editor.action.clipboardCopyAction');
	const target = await open('tsrs-paste.ts');
	target.selection = new vscode.Selection(1, 0, 1, 0);
	await vscode.commands.executeCommand('editor.action.pasteAs', { kind: 'text.updateImports.jsts' });
	await until('the paste', () => target.document.getText().includes('use = '), 40);
	assert.equal(target.document.getText(), 'import { shared } from "./tsrs-shared-b";\n\nexport const here = before;\nexport const use = [shared, local];');
	assert.deepEqual([target.selection.active.line, target.selection.active.character], [3, 35]);
	// Above the imports, with React missing on the same tags and a namespace import that each use goes through.
	const tags = await open('jsx/copy.tsx');
	tags.selection = new vscode.Selection(2, 0, 3, 0);
	await vscode.commands.executeCommand('editor.action.clipboardCopyAction');
	const top = await open('jsx/paste.tsx');
	top.selection = new vscode.Selection(0, 0, 0, 0);
	await vscode.commands.executeCommand('editor.action.pasteAs', { kind: 'text.updateImports.jsts' });
	await until('the paste of JSX', () => top.document.getText().includes('use = '), 40);
	assert.equal(top.document.getText(), 'export const use = [<widget.Widget />, <widget.Widget />];\nimport React from "./react";\nimport * as widget from "./widget";\n\nwidget;\n');
	assert(!vscode.languages.getDiagnostics().some(([uri]) => uri.path.includes('__paste')), 'the scratch document has diagnostics');
	noTsserver('a paste');
	ran('imports on paste');

	const move = async (from, to) => {
		const edit = new vscode.WorkspaceEdit();
		edit.renameFile(file(from), file(to));
		assert(await vscode.workspace.applyEdit(edit), `cannot move ${from}`);
	};
	const importer = await vscode.workspace.openTextDocument(file('tsrs-source.ts'));
	await move('tsrs-moved.ts', 'tsrs-moved-1.ts');
	await until('updated import', () => importer.getText().includes('./tsrs-moved-1'), 40);
	await settings.update('typescript.updateImportsOnFileMove.enabled', 'never', true);
	await move('tsrs-moved-1.ts', 'tsrs-moved-2.ts');
	assert(importer.getText().includes('./tsrs-moved-1'), 'updateImportsOnFileMove never is ignored');
	ran('updateImportsOnFileMove');

	await open('tsrs-smoke.ts');
	for (const restart of ['typescript.restartTsServer', 'typescript.reloadProjects']) {
		const [{ pid }] = tsrs();
		await vscode.commands.executeCommand(restart);
		await until(`new server after ${restart}`, () => tsrs().length === 1 && tsrs()[0].pid !== pid);
		await until(`TS2322 after ${restart}`, hasTypeError);
		await until(`types in MDX after ${restart}`, mdxHasTypes);
		noTsserver(restart);
	}
	ran('restart and reload');

	// tsrs has no refactorings. Asking for some releases the LSP server.
	const smoke = await open('tsrs-smoke.ts');
	smoke.selection = new vscode.Selection(0, 13, 0, 20);
	const refactorings = async () => (await vscode.commands.executeCommand('vscode.executeCodeActionProvider', uri, smoke.selection, 'refactor.extract')).map(action => action.title);
	const [more] = await vscode.commands.executeCommand('vscode.executeCodeActionProvider', uri, smoke.selection, 'refactor.extract');
	assert.equal(more?.title, 'More Refactorings...');
	noTsserver('listing the refactorings');
	await vscode.commands.executeCommand(more.command.command, ...more.command.arguments);
	await until('Extract from tsserver', async () => (await refactorings()).some(title => title.startsWith('Extract to')));
	ran('refactorings');

	// The old protocol is available to extensions, too.
	const info = await vscode.commands.executeCommand('typescript.tsserverRequest', 'quickinfo', { file: uri, line: 2, offset: 2 });
	assert(info?.body?.displayString?.includes('word'), JSON.stringify(info));
	await until('tsrs to stop after tsserver took over', () => !tsrs().length, 40);
	await until('typescript.goToSourceDefinition from tsserver', async () => (await commands()).includes('typescript.goToSourceDefinition'), 40);
	console.log('ok tsrs editor features, commands, tasks, restart and tsserver handoff');
};
