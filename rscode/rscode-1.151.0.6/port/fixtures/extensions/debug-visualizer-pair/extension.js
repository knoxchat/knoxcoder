const vscode = require('vscode');

exports.activate = context => {
	context.subscriptions.push(vscode.debug.registerDebugVisualizationTreeProvider('port.tree', {
		getTreeItem: ({ variable }) => ({ label: variable.name, description: variable.value, collapsibleState: vscode.TreeItemCollapsibleState.Collapsed, canEdit: true }),
		getChildren: () => ['first', 'second'].map(label => ({ label, description: `${label} value`, collapsibleState: vscode.TreeItemCollapsibleState.None })),
		editItem: (item, value) => ({ ...item, description: value }),
	}));
	context.subscriptions.push(vscode.debug.registerDebugVisualizationProvider('port.viz', {
		provideDebugVisualization: ({ variable }) => {
			const tree = new vscode.DebugVisualization('Show As Tree');
			tree.iconPath = new vscode.ThemeIcon('list-tree');
			tree.visualization = { treeId: 'port.tree' };
			if (variable.name === 'numbers') {
				return [tree];
			}
			const command = new vscode.DebugVisualization('Show Message');
			command.visualization = { title: 'Show Message', command: 'workbench.action.showCommands' };
			return [tree, command];
		},
	}));
};
