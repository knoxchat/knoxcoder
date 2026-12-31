const vscode = require('vscode');
const { typedName, variableNames, isEnvFile } = require('./lib');

const languages = ['javascript', 'typescript', 'javascriptreact', 'typescriptreact', 'vue', 'svelte', 'python', 'ruby', 'go', 'rust', 'php', 'dotenv'];

exports.activate = context => {
	const selector = languages.map(language => ({ scheme: 'file', language }));
	context.subscriptions.push(vscode.languages.registerCompletionItemProvider(selector, { provideCompletionItems }, '.', '[', '(', '"', "'", '`', '{'));
};

async function provideCompletionItems(document, position) {
	const name = typedName(document.lineAt(position).text.slice(0, position.character), document.languageId === 'dotenv');
	if (name === undefined) {
		return undefined;
	}
	const sources = new Map();
	for (const folder of foldersUp(document.uri)) {
		const entries = await readIfPresent(() => vscode.workspace.fs.readDirectory(folder));
		for (const [entry, type] of entries ?? []) {
			if (type !== vscode.FileType.File || !isEnvFile(entry)) {
				continue;
			}
			const file = vscode.Uri.joinPath(folder, entry);
			const bytes = await readIfPresent(() => vscode.workspace.fs.readFile(file));
			if (bytes === undefined) {
				continue;
			}
			const text = new TextDecoder().decode(bytes);
			for (const variable of variableNames(text)) {
				sources.set(variable, (sources.get(variable) ?? new Set()).add(vscode.workspace.asRelativePath(file)));
			}
		}
	}
	const range = new vscode.Range(position.translate(0, -name.length), position);
	return [...sources].map(([variable, files]) => {
		const item = new vscode.CompletionItem(variable, vscode.CompletionItemKind.Constant);
		item.range = range;
		item.detail = [...files].join(', ');
		return item;
	});
}

// A file or folder can disappear between opening the document and reading its environment.
async function readIfPresent(read) {
	try {
		return await read();
	} catch (error) {
		if (error?.code !== 'FileNotFound') {
			throw error;
		}
		return undefined;
	}
}

// The document's folder and each parent up to its workspace folder; outside a workspace, its own folder.
function foldersUp(uri) {
	const root = vscode.workspace.getWorkspaceFolder(uri)?.uri.path;
	const folders = [vscode.Uri.joinPath(uri, '..')];
	// A root written with a trailing slash never equals a parent's path: '/' ends the walk.
	while (root && folders.at(-1).path !== root && folders.at(-1).path !== '/') {
		folders.push(vscode.Uri.joinPath(folders.at(-1), '..'));
	}
	return folders;
}
