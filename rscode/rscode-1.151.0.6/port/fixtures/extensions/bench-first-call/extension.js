const { writeFileSync } = require('node:fs');
const vscode = require('vscode');

// The main thread answers getCommands. The host answers workspace.fs of a file: URI itself, which hides the wait.
exports.activate = async () => {
	await vscode.commands.getCommands(true);
	writeFileSync(`${process.env.BENCH_DATA}/first-call`, String(Date.now() / 1000));
};
