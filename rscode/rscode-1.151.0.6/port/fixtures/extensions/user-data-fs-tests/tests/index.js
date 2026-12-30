// workspace.fs on `vscode-userdata` resources: MainThreadFileSystem serves them from FileUserDataProvider.
// Run by port/tools/checks/user-data-fs-check.
const assert = require('assert');
const vscode = require('vscode');

let home;
const userHome = async () => {
	const { globalStorageUri } = await vscode.extensions.getExtension('port.user-data-fs-tests').activate();
	return home ??= vscode.Uri.joinPath(globalStorageUri, '..', '..').with({ scheme: 'file' });
};
const onDisk = async name => vscode.Uri.joinPath(await userHome(), name);
const userData = async name => (await onDisk(name)).with({ scheme: 'vscode-userdata' });
const text = bytes => Buffer.from(bytes).toString();

const checks = {
	async 'vscode-userdata is a writable file system'() {
		assert.strictEqual(vscode.workspace.fs.isWritableFileSystem('vscode-userdata'), true);
	},
	async 'settings.json stats as a file'() {
		assert.strictEqual((await vscode.workspace.fs.stat(await userData('settings.json'))).type, vscode.FileType.File);
	},
	async 'a write lands on the disk file and reads back'() {
		await vscode.workspace.fs.writeFile(await userData('fs-check.txt'), Buffer.from('written'));
		assert.strictEqual(text(await vscode.workspace.fs.readFile(await onDisk('fs-check.txt'))), 'written');
		assert.strictEqual(text(await vscode.workspace.fs.readFile(await userData('fs-check.txt'))), 'written');
	},
	async 'readDirectory lists the user home'() {
		const names = (await vscode.workspace.fs.readDirectory(await userData(''))).map(([name]) => name);
		assert.ok(names.includes('settings.json'), names.join());
	},
	async 'delete removes the disk file'() {
		await vscode.workspace.fs.delete(await userData('fs-check.txt'));
		await assert.rejects(vscode.workspace.fs.stat(await onDisk('fs-check.txt')));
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
