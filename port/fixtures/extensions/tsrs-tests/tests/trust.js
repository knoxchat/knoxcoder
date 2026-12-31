// Content mappers run only while every folder of the window is trusted. Each folder's mapper writes `marker` beside itself.
const assert = require('node:assert/strict');
const vscode = require('vscode');
const { execFileSync } = require('node:child_process');
const { existsSync } = require('node:fs');
const path = require('node:path');

async function until(what, check) {
	for (let attempt = 0; attempt < 120; attempt++) {
		const result = await check();
		if (result) return result;
		await new Promise(resolve => setTimeout(resolve, 250));
	}
	assert.fail(`timed out: ${what}`);
}

function tsrsPid() {
	const line = execFileSync('ps', ['-axo', 'ppid=,pid=,command='], { encoding: 'utf8' }).split('\n')
		.find(line => Number(line.trim().split(/\s+/)[0]) === process.pid && line.includes('/tsrs/tsrs --lsp'));
	return line && Number(line.trim().split(/\s+/)[1]);
}

const root = path.dirname(vscode.workspace.workspaceFile.fsPath);
const permitted = path.join(root, 'permitted');
const untrusted = path.join(path.dirname(root), 'untrusted');
const marker = folder => path.join(folder, `node_modules/${path.basename(folder)}-mapper/marker`);

async function addFolder(folder) {
	const changed = new Promise(resolve => vscode.workspace.onDidChangeWorkspaceFolders(resolve));
	assert(vscode.workspace.updateWorkspaceFolders(vscode.workspace.workspaceFolders.length, 0, { uri: vscode.Uri.file(folder) }));
	await changed;
}

async function analyse(folder, name) {
	const uri = vscode.Uri.file(path.join(folder, name));
	await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(uri));
	await until(`diagnostics of ${name}`, () => vscode.languages.getDiagnostics(uri).length);
	await new Promise(resolve => setTimeout(resolve, 1000));
}

async function replaceServer(stop) {
	const pid = await until('tsrs', tsrsPid);
	await stop(pid);
	await until('a new tsrs', () => tsrsPid() && tsrsPid() !== pid);
}

const restart = () => vscode.commands.executeCommand('typescript.restartTsServer');
const crash = pid => process.kill(pid, 'SIGKILL');

exports.run = async () => {
	assert(vscode.workspace.isTrusted, 'the window is not trusted');
	await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(vscode.Uri.file(path.join(root, 'main/a.ts'))));
	await until('tsrs', tsrsPid);

	await addFolder(permitted);
	await replaceServer(restart);
	await analyse(permitted, 'one.ts');
	assert(existsSync(marker(permitted)), 'the mapper of a trusted folder did not run');

	await addFolder(untrusted);
	await analyse(untrusted, 'one.ts');
	assert(!existsSync(marker(untrusted)), 'the mapper of an untrusted folder ran when the folder was added');
	await replaceServer(crash);
	await analyse(untrusted, 'two.ts');
	assert(!existsSync(marker(untrusted)), 'the mapper of an untrusted folder ran after a crash');
	await replaceServer(restart);
	await analyse(untrusted, 'three.ts');
	assert(!existsSync(marker(untrusted)), 'the mapper of an untrusted folder ran after a restart');
};
