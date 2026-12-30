// windows.yml's in-place update check: an installed user setup build checks its feed, then restarts to update.
// Check for Updates acts from Idle, Restart to Update from Ready (the setup downloaded and verified), when the app
// quits and the setup installs the next release; until then both do nothing.
const vscode = require('vscode');

exports.run = async () => {
	for (let tries = 0; tries < 240; tries++) {
		await vscode.commands.executeCommand('update.checkForUpdate');
		await vscode.commands.executeCommand('update.restart');
		await new Promise(resolve => setTimeout(resolve, 500));
	}
	throw new Error('no update was ready to install in 120 s');
};
