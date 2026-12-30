// Runs in a pre-release (Insiders) build from port/tools/release/update-check: the host sees VS Code Insiders' version and
// quality, an Open VSX extension whose engines.vscode is an `-insider` range installs and activates, and so does the
// pre-release of rust-analyzer the gallery installed before.
const assert = require('assert');
const vscode = require('vscode');

const checks = {
	'the host sees an Insiders build'() {
		assert.strictEqual(vscode.version, '1.147.0-insider');
		assert.strictEqual(vscode.env.appQuality, 'insider');
		assert.strictEqual(vscode.env.appName, 'RSCode');
	},
	async 'ms-vscode.hexeditor 1.11.1 from Open VSX (engines ^1.89.0-insider) installs and activates'() {
		const changed = new Promise(resolve => { const listener = vscode.extensions.onDidChange(() => { listener.dispose(); resolve(); }); });
		await vscode.commands.executeCommand('workbench.extensions.installExtension', vscode.Uri.file(process.env.INSIDER_VSIX));
		await changed;
		const hexeditor = vscode.extensions.getExtension('ms-vscode.hexeditor');
		assert.strictEqual(hexeditor.packageJSON.engines.vscode, '^1.89.0-insider');
		await hexeditor.activate();
		assert.strictEqual(hexeditor.isActive, true);
	},
	async 'the pre-release rust-lang.rust-analyzer from the gallery is installed as one and activates'() {
		const rustAnalyzer = vscode.extensions.getExtension('rust-lang.rust-analyzer');
		assert.match(rustAnalyzer.packageJSON.version, /^0\.4\./);
		assert.strictEqual(rustAnalyzer.packageJSON.preRelease, true);
		await rustAnalyzer.activate();
		assert.strictEqual(rustAnalyzer.isActive, true);
	},
	async 'a gallery install refuses the publisher trust dialog in extension tests'() {
		await assert.rejects(vscode.commands.executeCommand('workbench.extensions.installExtension', 'redhat.vscode-yaml'), /refused to show dialog in tests/);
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
