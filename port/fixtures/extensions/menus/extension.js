const vscode = require('vscode');

const COMPLETIONS = ['port inline one', 'port inline two'];

exports.activate = function (context) {
	context.subscriptions.push(vscode.commands.registerCommand('port.menus.inlineAction', () => {}));
	context.subscriptions.push(vscode.commands.registerCommand('port.menus.openMultiDiff', () => {
		const root = vscode.workspace.workspaceFolders[0].uri;
		const pair = (original, modified) => ({ originalUri: vscode.Uri.joinPath(root, original), modifiedUri: vscode.Uri.joinPath(root, modified) });
		return vscode.commands.executeCommand('_workbench.openMultiDiffEditor', { multiDiffSourceUri: vscode.Uri.parse('port-menus:/changes'), title: 'Port Changes', resources: [pair('notes.txt', 'README.md')] });
	}));
	context.subscriptions.push(vscode.commands.registerCommand('port.menus.openMultiDiffFiles', () => {
		const root = vscode.workspace.workspaceFolders[0].uri;
		const pair = name => ({ originalUri: vscode.Uri.joinPath(root, name.replace('.', '.orig.')), modifiedUri: vscode.Uri.joinPath(root, name) });
		return vscode.commands.executeCommand('_workbench.openMultiDiffEditor', { multiDiffSourceUri: vscode.Uri.parse('port-menus:/files'), title: 'Port Files', resources: ['a.ts', 'b.txt', 'c.md'].map(pair) });
	}));
	context.subscriptions.push(vscode.languages.registerInlineCompletionItemProvider({ language: 'plaintext' }, {
		provideInlineCompletionItems(document, position) {
			const typed = document.lineAt(position.line).text.slice(0, position.character);
			if (typed.length === 0) {
				return [];
			}
			const range = new vscode.Range(position.line, 0, position.line, position.character);
			const items = COMPLETIONS.filter(text => text.startsWith(typed)).map(text => new vscode.InlineCompletionItem(text, range));
			return { items, commands: [{ command: 'port.menus.inlineAction', title: 'Port List Command' }] };
		},
	}));
};
