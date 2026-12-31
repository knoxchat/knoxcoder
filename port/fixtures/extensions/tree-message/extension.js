// A tree view without items whose message has a paragraph with a link and an icon, then a primary, a secondary and a disabled button.
const vscode = require('vscode');

exports.activate = context => {
	const tree = vscode.window.createTreeView('portTreeMessage.view', { treeDataProvider: { getChildren: () => [], getTreeItem: item => item } });
	tree.message = new vscode.MarkdownString('Nothing to show yet, $(info) read [the docs](https://code.visualstudio.com).\n[$(github) Publish to GitHub](command:portTreeMessage.publish)\n[Second](command:portTreeMessage.publish)\n\n[$(lock) Disabled](command:portTreeMessage.disabled)', true);
	context.subscriptions.push(tree, vscode.commands.registerCommand('portTreeMessage.publish', () => {}), vscode.commands.registerCommand('portTreeMessage.disabled', () => {}));
};
