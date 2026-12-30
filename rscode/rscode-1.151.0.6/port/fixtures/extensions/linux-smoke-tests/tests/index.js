// The Linux build under Xvfb: port/tools/linux/smoke opens a git repository copy of port/fixtures/workspace.
const assert = require('assert');
const fs = require('fs');
const vscode = require('vscode');

const folder = () => vscode.workspace.workspaceFolders[0].uri;

const checks = {
	async 'git activates and opens the folder repository'() {
		const git = (await vscode.extensions.getExtension('vscode.git').activate()).getAPI(1);
		for (let tries = 0; git.repositories.length === 0 && tries < 100; tries++) {
			await new Promise(resolve => setTimeout(resolve, 100));
		}
		assert.strictEqual(git.repositories[0]?.rootUri.fsPath, folder().fsPath);
	},
	async 'emmet activates'() {
		const emmet = vscode.extensions.getExtension('vscode.emmet');
		await emmet.activate();
		assert.ok(emmet.isActive);
	},
	async 'an edit is saved to disk'() {
		const uri = vscode.Uri.joinPath(folder(), 'notes.txt');
		const editor = await vscode.window.showTextDocument(uri);
		await editor.edit(edit => edit.insert(new vscode.Position(0, 0), 'linux smoke\n'));
		assert.ok(await editor.document.save());
		assert.ok(fs.readFileSync(uri.fsPath, 'utf8').startsWith('linux smoke\n'));
	},
};

exports.run = async () => {
	let failed = 0;
	for (const [name, check] of Object.entries(checks)) {
		try {
			await check();
			console.log(`ok ${name}`);
		} catch (error) {
			failed++;
			console.log(`FAILED ${name}: ${error.message}`);
		}
	}
	if (failed) {
		throw new Error(`${failed} failed`);
	}
};
