const vscode = require('vscode');

function activate() {
	const message = 'debug-extension activated';
	vscode.window.showInformationMessage(message);
}

module.exports = { activate };
