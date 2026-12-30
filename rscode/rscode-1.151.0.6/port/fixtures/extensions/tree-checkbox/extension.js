// A tree whose items have checkboxes, tooltips the extension resolves on hover, and a drag and drop controller that moves an item under another.
const vscode = require('vscode');

exports.activate = context => {
	const children = { '': ['Fruits', 'Vegetables'], Fruits: ['Apple', 'Banana'], Vegetables: ['Carrot'] };
	const changed = new vscode.EventEmitter();
	const provider = {
		onDidChangeTreeData: changed.event,
		getChildren: item => children[item ?? ''] ?? [],
		getTreeItem: label => {
			const item = new vscode.TreeItem(label, children[label] ? vscode.TreeItemCollapsibleState.Expanded : vscode.TreeItemCollapsibleState.None);
			item.checkboxState = label === 'Banana' ? vscode.TreeItemCheckboxState.Checked : vscode.TreeItemCheckboxState.Unchecked;
			return item;
		},
		resolveTreeItem: (item, label) => {
			item.tooltip = `Resolved ${label}`;
			return new Promise(resolve => setTimeout(() => resolve(item), 1500));
		},
	};
	const mime = 'application/vnd.code.tree.portTreeCheckbox.view';
	let dragged = [];
	const dragAndDropController = {
		dropMimeTypes: [mime],
		dragMimeTypes: [],
		handleDrag: source => { dragged = source; },
		handleDrop: async target => {
			for (const label of dragged) {
				for (const key of Object.keys(children)) children[key] = children[key].filter(child => child !== label);
				(children[target ?? ''] ??= []).push(label);
			}
			changed.fire();
		},
	};
	context.subscriptions.push(vscode.window.createTreeView('portTreeCheckbox.view', { treeDataProvider: provider, dragAndDropController }));
};
